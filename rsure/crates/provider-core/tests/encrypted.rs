//! Encrypted provider columns: round trips with the configuration installed and with it off, Rails
//! output read back, and jsonb payloads written through `ibkr_items` and `ibkr_accounts`.
//!
//! [`kernel::encryption::install`] is process-wide, so every test takes [`LOCK`] and sets the
//! configuration it needs before it runs.

use chrono::Utc;
use kernel::encryption::{self, Encryption};
use kernel::test_support::{self, TestDb, identify};
use provider_core::encrypted::{DeterministicText, EncryptedJson, RandomText};
use serde_json::{Value, json};
use tokio::sync::{Mutex, MutexGuard};
use uuid::Uuid;

const SECRET_KEY_BASE: &str = "test-secret-key-base-for-rsure-0123456789";

/// `ActiveRecord::Encryption` of "alice@example.com", deterministic, under the keys above.
const RUBY_DET_EMAIL: &str = r#"{"p":"DiUoU7etiP5/vaA422oOHXo=","h":{"iv":"bnCaMcxvbz9L/z0F","at":"IVgVzxflzTSvsa3EQzjqSw=="}}"#;
/// `ActiveRecord::Encryption` of "Jürgen", random.
const RUBY_RAND_SHORT: &str =
    r#"{"p":"3ZMAjhdsSg==","h":{"iv":"PXBXmq5IRShtNZkz","at":"f4VhDJkfHX7QPO60bMeTMQ=="}}"#;

static LOCK: Mutex<()> = Mutex::const_new(());

/// Holds the lock and installs the configuration, or none when `encrypted` is false.
async fn configure(encrypted: bool) -> MutexGuard<'static, ()> {
    let guard = LOCK.lock().await;
    encryption::install(encrypted.then(|| Encryption::from_secret_key_base(SECRET_KEY_BASE)));
    guard
}

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.expect("fixtures load");
    db
}

/// An `ibkr_items` row with the given credentials, and an `ibkr_accounts` row with the given
/// holdings payload. Returns the account's id.
async fn insert_ibkr(
    db: &TestDb,
    query_id: &DeterministicText,
    token: &RandomText,
    holdings: &Value,
) -> Uuid {
    let now = Utc::now().naive_utc();
    let item: Uuid = sqlx::query_scalar(
        "INSERT INTO ibkr_items (family_id, query_id, token, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $4) RETURNING id",
    )
    .bind(identify("dylan_family"))
    .bind(query_id)
    .bind(token)
    .bind(now)
    .fetch_one(&**db)
    .await
    .expect("ibkr item inserted");
    sqlx::query_scalar(
        "INSERT INTO ibkr_accounts (ibkr_item_id, raw_holdings_payload, created_at, updated_at) \
         VALUES ($1, $2, $3, $3) RETURNING id",
    )
    .bind(item)
    .bind(EncryptedJson::to_column(holdings))
    .bind(now)
    .fetch_one(&**db)
    .await
    .expect("ibkr account inserted")
}

async fn stored_json(db: &TestDb, id: Uuid) -> Value {
    sqlx::query_scalar("SELECT raw_holdings_payload FROM ibkr_accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&**db)
        .await
        .expect("payload read")
}

fn holdings() -> Value {
    json!([
        { "symbol": "AAPL", "qty": "10.5", "currency": "USD", "notes": "Jürgen's long text, padded so that it is compressed by the envelope writer" },
        { "symbol": "VWRL", "qty": "3" }
    ])
}

#[tokio::test]
async fn deterministic_text_round_trips_with_encryption() {
    let _guard = configure(true).await;

    let text = DeterministicText::new("query-123");
    let stored = text.stored();

    assert_ne!(stored, "query-123");
    assert!(Encryption::is_encrypted(&stored));
    assert_eq!(DeterministicText::read(&stored), text);
}

#[tokio::test]
async fn deterministic_text_gives_equal_ciphertext_for_equal_text() {
    let _guard = configure(true).await;

    assert_eq!(
        DeterministicText::new("query-123").stored(),
        DeterministicText::new("query-123").stored()
    );
    assert_ne!(
        DeterministicText::new("query-123").stored(),
        DeterministicText::new("query-124").stored()
    );
}

#[tokio::test]
async fn deterministic_text_does_not_downcase() {
    let _guard = configure(true).await;

    let upper = DeterministicText::new("Query-ABC");

    assert_ne!(upper.stored(), DeterministicText::new("query-abc").stored());
    assert_eq!(
        DeterministicText::read(&upper.stored()).as_str(),
        "Query-ABC"
    );
}

#[tokio::test]
async fn deterministic_text_reads_a_value_rails_encrypted() {
    let _guard = configure(true).await;

    assert_eq!(
        DeterministicText::read(RUBY_DET_EMAIL).as_str(),
        "alice@example.com"
    );
}

#[tokio::test]
async fn deterministic_lookup_matches_the_envelope_and_the_plaintext() {
    let _guard = configure(true).await;

    let text = DeterministicText::new("query-123");

    assert_eq!(
        text.lookup_values(),
        vec![text.stored(), "query-123".to_string()]
    );
}

#[tokio::test]
async fn deterministic_lookup_drops_plaintext_once_support_is_off() {
    let _guard = LOCK.lock().await;
    encryption::install(Some(
        Encryption::from_secret_key_base(SECRET_KEY_BASE).with_support_unencrypted_data(false),
    ));

    let text = DeterministicText::new("query-123");
    let expected = vec![text.stored()];
    let lookups = text.lookup_values();
    let read = DeterministicText::read("legacy-plaintext");
    encryption::install(None);

    assert_eq!(lookups, expected);
    assert_eq!(read.as_str(), "legacy-plaintext");
}

#[tokio::test]
async fn random_text_round_trips_with_encryption_and_differs_each_time() {
    let _guard = configure(true).await;

    let first = RandomText::new("flex-token-value").stored();
    let second = RandomText::new("flex-token-value").stored();

    assert_ne!(first, second);
    assert_eq!(RandomText::read(&first).as_str(), "flex-token-value");
    assert_eq!(RandomText::read(&second).as_str(), "flex-token-value");
}

#[tokio::test]
async fn random_text_reads_a_value_rails_encrypted() {
    let _guard = configure(true).await;

    assert_eq!(RandomText::read(RUBY_RAND_SHORT).as_str(), "Jürgen");
}

#[tokio::test]
async fn text_round_trips_with_encryption_off() {
    let _guard = configure(false).await;

    assert_eq!(DeterministicText::new("query-123").stored(), "query-123");
    assert_eq!(
        RandomText::new("flex-token-value").stored(),
        "flex-token-value"
    );
    assert_eq!(DeterministicText::read("query-123").as_str(), "query-123");
    assert_eq!(
        RandomText::read("flex-token-value").as_str(),
        "flex-token-value"
    );
    assert_eq!(
        DeterministicText::new("query-123").lookup_values(),
        vec!["query-123".to_string()]
    );
}

#[tokio::test]
async fn debug_output_hides_the_secret() {
    let _guard = configure(true).await;

    let token = RandomText::new("s3cr3t-token-value");
    let query = DeterministicText::new("q-secret-query");

    let shown = format!("{token:?} {query:?}");

    assert!(shown.contains("[FILTERED]"), "{shown}");
    assert!(!shown.contains("s3cr3t-token-value"), "{shown}");
    assert!(!shown.contains("q-secret-query"), "{shown}");
}

#[tokio::test]
async fn credentials_are_stored_encrypted_and_decoded_by_sqlx() {
    let _guard = configure(true).await;
    let db = fixture_db().await;
    let query = DeterministicText::new("q-123");
    let token = RandomText::new("flex-token-value");
    let account = insert_ibkr(&db, &query, &token, &json!([])).await;

    let (raw_query, raw_token): (String, String) =
        sqlx::query_as("SELECT query_id, token FROM ibkr_items WHERE id = (SELECT ibkr_item_id FROM ibkr_accounts WHERE id = $1)")
            .bind(account)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert!(Encryption::is_encrypted(&raw_query));
    assert!(Encryption::is_encrypted(&raw_token));

    let (read_query, read_token): (DeterministicText, RandomText) =
        sqlx::query_as("SELECT query_id, token FROM ibkr_items WHERE id = (SELECT ibkr_item_id FROM ibkr_accounts WHERE id = $1)")
            .bind(account)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(read_query.as_str(), "q-123");
    assert_eq!(read_token.as_str(), "flex-token-value");
}

#[tokio::test]
async fn encrypted_json_round_trips_through_a_jsonb_column() {
    let _guard = configure(true).await;
    let db = fixture_db().await;
    let account = insert_ibkr(
        &db,
        &DeterministicText::new("q"),
        &RandomText::new("t"),
        &holdings(),
    )
    .await;

    let raw = stored_json(&db, account).await;
    let read_back = EncryptedJson::from_column(&raw);

    assert!(
        raw.get("p").is_some() && raw.get("h").is_some(),
        "the envelope is the column value: {raw}"
    );
    assert!(
        !raw.to_string().contains("AAPL"),
        "plaintext must not reach the column: {raw}"
    );
    assert_eq!(read_back, holdings());
}

#[tokio::test]
async fn encrypted_json_round_trips_with_encryption_off() {
    let _guard = configure(false).await;
    let db = fixture_db().await;
    let account = insert_ibkr(
        &db,
        &DeterministicText::new("q"),
        &RandomText::new("t"),
        &holdings(),
    )
    .await;

    let raw = stored_json(&db, account).await;

    assert_eq!(raw, holdings());
    assert_eq!(EncryptedJson::from_column(&raw), holdings());
}

#[tokio::test]
async fn encrypted_json_reads_plaintext_rows_while_encryption_is_on() {
    let _guard = configure(true).await;
    let db = fixture_db().await;
    let account = insert_ibkr(
        &db,
        &DeterministicText::new("q"),
        &RandomText::new("t"),
        &json!([]),
    )
    .await;
    sqlx::query("UPDATE ibkr_accounts SET raw_holdings_payload = $1 WHERE id = $2")
        .bind(holdings())
        .bind(account)
        .execute(&*db)
        .await
        .unwrap();

    let raw = stored_json(&db, account).await;

    assert_eq!(EncryptedJson::from_column(&raw), holdings());
}

#[tokio::test]
async fn encrypted_json_keeps_null_as_null() {
    let _guard = configure(true).await;

    assert_eq!(EncryptedJson::to_column(&Value::Null), Value::Null);
    assert_eq!(EncryptedJson::from_column(&Value::Null), Value::Null);
}

#[tokio::test]
async fn encrypted_json_returns_a_plain_object_it_cannot_decrypt() {
    let _guard = configure(true).await;
    let plain = json!({ "p": "not base64!", "h": {} });

    assert_eq!(EncryptedJson::from_column(&plain), plain);
}

#[tokio::test]
async fn encrypted_json_envelope_is_random_per_write() {
    let _guard = configure(true).await;

    assert_ne!(
        EncryptedJson::to_column(&holdings()),
        EncryptedJson::to_column(&holdings())
    );
}
