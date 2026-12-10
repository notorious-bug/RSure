//! Entry service: creating a manual transaction. Ports the sign and sync rules of Sure's
//! `transactions_controller#create` (`entry_params`: nature `inflow` stores a negative amount)
//! and `Syncable#sync_later`.

use std::str::FromStr;
use std::sync::{Arc, Mutex};

use chrono::NaiveDate;
use feat_entries::service::{self, Nature, NewTransaction};
use kernel::AppState;
use kernel::hooks::{EntryChange, EntryChanged, Hooks};
use kernel::models::TransactionKind;
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;
use uuid::Uuid;

fn date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 5).unwrap()
}

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    db
}

/// App state whose hooks record every `EntryChanged` event.
fn recording_state(db: &TestDb) -> (AppState, Arc<Mutex<Vec<EntryChanged>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let mut hooks = Hooks::default();
    hooks.on_entry_changed(move |_state, event| {
        let sink = sink.clone();
        async move {
            sink.lock().unwrap().push(event);
            Ok(())
        }
    });
    let state = AppState {
        hooks: Arc::new(hooks),
        ..test_support::app_state(db)
    };
    (state, events)
}

fn input(amount: &str, nature: Nature) -> NewTransaction {
    NewTransaction {
        account_id: identify("depository"),
        name: "Coffee".to_string(),
        date: date(),
        amount: Decimal::from_str(amount).unwrap(),
        nature,
        currency: "USD".to_string(),
        kind: TransactionKind::Standard,
        category_id: None,
        merchant_id: None,
        notes: None,
        excluded: false,
    }
}

async fn entry_count(db: &TestDb) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM entries")
        .fetch_one(&**db)
        .await
        .unwrap()
}

#[tokio::test]
async fn create_transaction_stores_outflow_as_positive_amount() {
    let db = fixture_db().await;
    let (state, _) = recording_state(&db);

    let id = service::create_transaction(
        &state,
        identify("dylan_family"),
        input("25.50", Nature::Outflow),
    )
    .await
    .unwrap();

    let (amount, entryable_type, name, currency): (Decimal, String, String, String) =
        sqlx::query_as("SELECT amount, entryable_type, name, currency FROM entries WHERE id = $1")
            .bind(id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(amount, Decimal::from_str("25.50").unwrap());
    assert_eq!(entryable_type, "Transaction");
    assert_eq!(name, "Coffee");
    assert_eq!(currency, "USD");
}

#[tokio::test]
async fn create_transaction_stores_inflow_as_negative_amount() {
    let db = fixture_db().await;
    let (state, _) = recording_state(&db);

    let id = service::create_transaction(
        &state,
        identify("dylan_family"),
        input("100", Nature::Inflow),
    )
    .await
    .unwrap();

    let amount: Decimal = sqlx::query_scalar("SELECT amount FROM entries WHERE id = $1")
        .bind(id)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(amount, Decimal::from_str("-100").unwrap());
}

#[tokio::test]
async fn create_transaction_requests_a_sync_from_the_entry_date() {
    let db = fixture_db().await;
    let (state, _) = recording_state(&db);

    service::create_transaction(
        &state,
        identify("dylan_family"),
        input("10", Nature::Outflow),
    )
    .await
    .unwrap();

    let window_start: Option<NaiveDate> = sqlx::query_scalar(
        "SELECT window_start_date FROM syncs WHERE syncable_type = 'Account' AND syncable_id = $1",
    )
    .bind(identify("depository"))
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(window_start, Some(date()));
}

#[tokio::test]
async fn create_transaction_fires_entry_changed() {
    let db = fixture_db().await;
    let (state, events) = recording_state(&db);

    let id = service::create_transaction(
        &state,
        identify("dylan_family"),
        input("10", Nature::Outflow),
    )
    .await
    .unwrap();

    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].entry_id, id);
    assert_eq!(events[0].account_id, identify("depository"));
    assert_eq!(events[0].family_id, identify("dylan_family"));
    assert_eq!(events[0].change, EntryChange::Created);
    assert_eq!(events[0].date, date());
}

#[tokio::test]
async fn create_transaction_refuses_an_account_of_another_family() {
    let db = fixture_db().await;
    let (state, events) = recording_state(&db);
    let before = entry_count(&db).await;

    let result =
        service::create_transaction(&state, identify("empty"), input("10", Nature::Outflow)).await;

    assert!(result.is_err());
    assert_eq!(entry_count(&db).await, before);
    assert!(events.lock().unwrap().is_empty());
}

async fn create_one(state: &AppState, amount: &str, nature: Nature) -> uuid::Uuid {
    service::create_transaction(state, identify("dylan_family"), input(amount, nature))
        .await
        .unwrap()
}

#[tokio::test]
async fn update_transaction_stores_new_sign_and_marks_user_modified() {
    let db = fixture_db().await;
    let (state, events) = recording_state(&db);
    let id = create_one(&state, "10", Nature::Outflow).await;

    let mut edit = input("30", Nature::Inflow);
    edit.name = "Lunch".to_string();
    service::update_transaction(&state, identify("dylan_family"), id, edit)
        .await
        .unwrap();

    let (amount, name, user_modified): (Decimal, String, bool) =
        sqlx::query_as("SELECT amount, name, user_modified FROM entries WHERE id = $1")
            .bind(id)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(amount, Decimal::from_str("-30").unwrap());
    assert_eq!(name, "Lunch");
    assert!(user_modified);
    let events = events.lock().unwrap();
    assert_eq!(events.last().unwrap().change, EntryChange::Updated);
}

#[tokio::test]
async fn update_transaction_refuses_an_entry_of_another_family() {
    let db = fixture_db().await;
    let (state, _) = recording_state(&db);
    let id = create_one(&state, "10", Nature::Outflow).await;

    let result =
        service::update_transaction(&state, identify("empty"), id, input("5", Nature::Outflow))
            .await;

    assert!(result.is_err());
}

#[tokio::test]
async fn delete_transaction_removes_entry_and_transaction_and_requests_sync() {
    let db = fixture_db().await;
    let (state, events) = recording_state(&db);
    let entries_before = entry_count(&db).await;
    let id = create_one(&state, "10", Nature::Outflow).await;
    let transaction_id: Uuid = sqlx::query_scalar("SELECT entryable_id FROM entries WHERE id = $1")
        .bind(id)
        .fetch_one(&*db)
        .await
        .unwrap();

    service::delete_transaction(&state, identify("dylan_family"), id)
        .await
        .unwrap();

    assert_eq!(entry_count(&db).await, entries_before);
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
    let events = events.lock().unwrap();
    assert_eq!(events.last().unwrap().change, EntryChange::Deleted);
}

async fn user_modified(db: &TestDb, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT user_modified FROM entries WHERE id = $1")
        .bind(id)
        .fetch_one(&**db)
        .await
        .unwrap()
}

async fn entry_locks(db: &TestDb, id: Uuid) -> serde_json::Value {
    sqlx::query_scalar("SELECT locked_attributes FROM entries WHERE id = $1")
        .bind(id)
        .fetch_one(&**db)
        .await
        .unwrap()
}

async fn transaction_locks(db: &TestDb, id: Uuid) -> serde_json::Value {
    sqlx::query_scalar(
        "SELECT t.locked_attributes FROM transactions t JOIN entries e ON e.entryable_id = t.id WHERE e.id = $1",
    )
    .bind(id)
    .fetch_one(&**db)
    .await
    .unwrap()
}

fn lock_keys(locks: &serde_json::Value) -> Vec<String> {
    let mut keys: Vec<String> = locks.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    keys
}

#[tokio::test]
async fn create_transaction_marks_the_entry_user_modified() {
    let db = fixture_db().await;
    let (state, _) = recording_state(&db);

    let id = create_one(&state, "10", Nature::Outflow).await;

    assert!(user_modified(&db, id).await);
}

#[tokio::test]
async fn create_transaction_locks_the_fields_it_sets() {
    let db = fixture_db().await;
    let (state, _) = recording_state(&db);

    let id = create_one(&state, "10", Nature::Outflow).await;

    // Sure's lock_saved_attributes! locks what the save changed: the entry's set fields, and the
    // transaction's kind only when it differs from the column default ("standard").
    assert_eq!(
        lock_keys(&entry_locks(&db, id).await),
        vec!["amount", "currency", "date", "name"]
    );
    assert!(lock_keys(&transaction_locks(&db, id).await).is_empty());
}

#[tokio::test]
async fn update_transaction_locks_only_the_fields_it_changed() {
    let db = fixture_db().await;
    let (state, _) = recording_state(&db);
    let id = create_one(&state, "10", Nature::Outflow).await;
    sqlx::query("UPDATE entries SET locked_attributes = '{}' WHERE id = $1")
        .bind(id)
        .execute(&*db)
        .await
        .unwrap();

    let mut edit = input("10", Nature::Outflow);
    edit.name = "Lunch".to_string();
    service::update_transaction(&state, identify("dylan_family"), id, edit)
        .await
        .unwrap();

    assert_eq!(lock_keys(&entry_locks(&db, id).await), vec!["name"]);
    assert!(user_modified(&db, id).await);
}

#[tokio::test]
async fn delete_transaction_refuses_an_entry_of_another_family() {
    let db = fixture_db().await;
    let (state, _) = recording_state(&db);
    let id = create_one(&state, "10", Nature::Outflow).await;
    let before = entry_count(&db).await;

    let result = service::delete_transaction(&state, identify("empty"), id).await;

    assert!(result.is_err());
    assert_eq!(entry_count(&db).await, before);
}

#[tokio::test]
async fn delete_transaction_destroys_its_transfer_and_frees_the_other_leg() {
    let db = fixture_db().await;
    let (state, _) = recording_state(&db);
    sqlx::query("UPDATE transfers SET status = 'confirmed'")
        .execute(&*db)
        .await
        .unwrap();
    sqlx::query("UPDATE transactions SET kind = 'funds_movement' WHERE id IN ($1, $2)")
        .bind(identify("transfer_in"))
        .bind(identify("transfer_out"))
        .execute(&*db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO rejected_transfers (inflow_transaction_id, outflow_transaction_id, created_at, updated_at) \
         VALUES ($1, $2, now(), now())",
    )
    .bind(identify("transfer_in"))
    .bind(identify("transfer_out"))
    .execute(&*db)
    .await
    .unwrap();
    let entry_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(identify("transfer_out"))
    .fetch_one(&*db)
    .await
    .unwrap();

    service::delete_transaction(&state, identify("dylan_family"), entry_id)
        .await
        .unwrap();

    let transfers: i64 = sqlx::query_scalar("SELECT count(*) FROM transfers")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(transfers, 0);
    let rejected: i64 = sqlx::query_scalar("SELECT count(*) FROM rejected_transfers")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(rejected, 0);
    let kind: String = sqlx::query_scalar("SELECT kind FROM transactions WHERE id = $1")
        .bind(identify("transfer_in"))
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(kind, "standard");
}
