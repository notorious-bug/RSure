//! `DebugLogEntry.log!` and `capture`, ported from `test/models/debug_log_entry_test.rb`, plus the
//! resolution and metadata rules of `DebugLogEntry.log!`.

use chrono::Utc;
use kernel::db::Db;
use kernel::test_support::{self, TestDb, identify};
use provider_core::debug_log::{DebugLog, Level, capture, log};
use serde_json::{Value, json};
use uuid::Uuid;

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.expect("fixtures load");
    db
}

fn now() -> chrono::NaiveDateTime {
    Utc::now().naive_utc()
}

async fn account_family(db: &Db, account_id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT family_id FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .expect("account exists")
}

/// The stored resolution of one entry: family, account, user, account provider, metadata, provider key.
#[derive(Debug, sqlx::FromRow)]
struct Stored {
    family_id: Option<Uuid>,
    account_id: Option<Uuid>,
    user_id: Option<Uuid>,
    account_provider_id: Option<Uuid>,
    metadata: Value,
    provider_key: Option<String>,
    level: String,
}

async fn stored(db: &Db, id: Uuid) -> Stored {
    sqlx::query_as(
        "SELECT family_id, account_id, user_id, account_provider_id, metadata, provider_key, level \
         FROM debug_log_entries WHERE id = $1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .expect("entry stored")
}

async fn write(db: &Db, entry: &DebugLog) -> Uuid {
    let mut conn = db.acquire().await.expect("connection");
    log(&mut conn, entry, now()).await.expect("entry written")
}

fn entry() -> DebugLog {
    DebugLog::new(
        "provider_sync",
        Level::Warn,
        "Provider event",
        "Provider::Test",
    )
}

/// An `account_providers` row for an IBKR account, inserted directly.
async fn insert_account_provider(db: &Db, account_id: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO account_providers (account_id, provider_type, provider_id, created_at, updated_at) \
         VALUES ($1, 'IbkrAccount', $2, now(), now()) RETURNING id",
    )
    .bind(account_id)
    .bind(Uuid::new_v4())
    .fetch_one(db)
    .await
    .expect("account provider inserted")
}

#[tokio::test]
async fn capture_infers_provider_key_and_family_from_account() {
    // Sure passes `provider: :twelve_data` and derives the key; RSure takes the key as given.
    let db = fixture_db().await;
    let account = identify("depository");
    let id = write(
        &db,
        &entry()
            .with_account_id(account)
            .with_provider_key("twelve_data")
            .with_metadata(json!({ "test": true })),
    )
    .await;

    let row = stored(&db, id).await;

    assert_eq!(row.provider_key.as_deref(), Some("twelve_data"));
    assert_eq!(row.account_id, Some(account));
    assert_eq!(row.family_id, Some(account_family(&db, account).await));
    assert_eq!(row.metadata, json!({ "test": true }));
    assert_eq!(row.level, "warn");
}

#[tokio::test]
async fn family_id_wins_over_the_account_family() {
    let db = fixture_db().await;
    let empty = identify("empty");
    let id = write(
        &db,
        &entry()
            .with_family_id(empty)
            .with_account_id(identify("depository")),
    )
    .await;

    assert_eq!(stored(&db, id).await.family_id, Some(empty));
}

#[tokio::test]
async fn family_falls_back_to_the_user_when_no_account_is_known() {
    let db = fixture_db().await;
    let user = identify("family_admin");
    let user_family: Uuid = sqlx::query_scalar("SELECT family_id FROM users WHERE id = $1")
        .bind(user)
        .fetch_one(&*db)
        .await
        .unwrap();
    let id = write(&db, &entry().with_user_id(user)).await;

    let row = stored(&db, id).await;

    assert_eq!(row.user_id, Some(user));
    assert_eq!(row.family_id, Some(user_family));
    assert_eq!(row.account_id, None);
}

#[tokio::test]
async fn account_and_family_come_from_the_account_provider() {
    let db = fixture_db().await;
    let account = identify("investment");
    let link = insert_account_provider(&db, account).await;
    let id = write(&db, &entry().with_account_provider_id(link)).await;

    let row = stored(&db, id).await;

    assert_eq!(row.account_provider_id, Some(link));
    assert_eq!(row.account_id, Some(account));
    assert_eq!(row.family_id, Some(account_family(&db, account).await));
}

#[tokio::test]
async fn an_account_id_that_matches_no_row_falls_back_to_the_account_provider() {
    let db = fixture_db().await;
    let account = identify("investment");
    let link = insert_account_provider(&db, account).await;
    let id = write(
        &db,
        &entry()
            .with_account_id(Uuid::new_v4())
            .with_account_provider_id(link),
    )
    .await;

    assert_eq!(stored(&db, id).await.account_id, Some(account));
}

#[tokio::test]
async fn ids_that_match_no_row_are_stored_as_null() {
    let db = fixture_db().await;
    let id = write(
        &db,
        &entry()
            .with_family_id(Uuid::new_v4())
            .with_user_id(Uuid::new_v4())
            .with_account_provider_id(Uuid::new_v4()),
    )
    .await;

    let row = stored(&db, id).await;

    assert_eq!(row.family_id, None);
    assert_eq!(row.user_id, None);
    assert_eq!(row.account_provider_id, None);
    assert_eq!(row.account_id, None);
}

#[tokio::test]
async fn a_blank_provider_key_is_stored_as_null() {
    let db = fixture_db().await;
    let id = write(&db, &entry().with_provider_key("  ")).await;

    assert_eq!(stored(&db, id).await.provider_key, None);
}

#[tokio::test]
async fn null_metadata_is_stored_as_an_empty_object() {
    let db = fixture_db().await;
    let id = write(&db, &entry().with_metadata(Value::Null)).await;

    assert_eq!(stored(&db, id).await.metadata, json!({}));
}

#[tokio::test]
async fn a_non_object_metadata_value_is_stored_as_its_text() {
    let db = fixture_db().await;
    let number = write(&db, &entry().with_metadata(json!(42))).await;
    let text = write(&db, &entry().with_metadata(json!("boom"))).await;
    let blank = write(&db, &entry().with_metadata(json!("   "))).await;

    assert_eq!(stored(&db, number).await.metadata, json!({ "value": "42" }));
    assert_eq!(stored(&db, text).await.metadata, json!({ "value": "boom" }));
    assert_eq!(stored(&db, blank).await.metadata, json!({}));
}

#[tokio::test]
async fn capture_writes_the_entry() {
    let db = fixture_db().await;
    capture(&db, entry().with_account_id(identify("depository"))).await;

    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM debug_log_entries WHERE message = 'Provider event'",
    )
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn capture_swallows_a_failed_write() {
    // A NUL byte cannot be stored in PostgreSQL text, so the insert fails. Sure's `capture` rescues
    // the error and returns nil; here the call returns and nothing is written.
    let db = fixture_db().await;
    capture(
        &db,
        DebugLog::new(
            "provider_sync",
            Level::Error,
            "bad\0message",
            "Provider::Test",
        ),
    )
    .await;

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM debug_log_entries")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn log_reports_the_failed_write_that_capture_swallows() {
    let db = fixture_db().await;
    let mut conn = db.acquire().await.unwrap();
    let result = log(
        &mut conn,
        &DebugLog::new(
            "provider_sync",
            Level::Error,
            "bad\0message",
            "Provider::Test",
        ),
        now(),
    )
    .await;

    assert!(result.is_err());
}
