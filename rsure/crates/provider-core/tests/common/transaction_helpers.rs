//! Shared setup for the transaction import tests: a fresh database with Sure's fixtures, the
//! adapter for a fixture account, and SQL inserts for the rows Sure's test helpers create
//! (`account.entries.create!` with a `Transaction`, locks set by `lock_saved_attributes!`).
#![allow(dead_code)]

use chrono::{Duration, NaiveDate, NaiveDateTime, Utc};
use feat_transfers::model::{self as transfers, TransferError};
use kernel::db::Db;
use kernel::models::{Account, Entry, Transaction, TransferStatus};
use kernel::test_support::{self, TestDb, identify};
use provider_core::import_adapter::{ImportAdapter, ImportError, ImportTransaction};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

/// `Time.current` for the stored timestamps.
pub fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

/// `Date.current`: the real UTC date, so fixture ERB dates and test dates agree.
pub fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// `n.days.ago.to_date`.
pub fn days_ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

/// `n.days.from_now.to_date`.
pub fn days_from_now(days: i64) -> NaiveDate {
    today() + Duration::days(days)
}

/// `n.hours.ago` and similar, as a stored timestamp.
pub fn hours_ago(hours: i64) -> NaiveDateTime {
    now() - Duration::hours(hours)
}

pub fn days_ago_time(days: i64) -> NaiveDateTime {
    now() - Duration::days(days)
}

/// A fresh database with Sure's fixtures loaded.
pub async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.expect("fixtures load");
    db
}

/// `families(:dylan_family)`.
pub fn dylan_family() -> Uuid {
    identify("dylan_family")
}

/// `accounts(label)`.
pub async fn account(db: &Db, label: &str) -> Account {
    sqlx::query_as("SELECT * FROM accounts WHERE id = $1")
        .bind(identify(label))
        .fetch_one(db)
        .await
        .expect("fixture account")
}

/// `Account::ProviderImportAdapter.new(accounts(label))`.
pub async fn adapter(db: &Db, label: &str) -> ImportAdapter {
    ImportAdapter::new(account(db, label).await)
}

/// Runs one import in its own transaction, as a sync batch does, and commits it.
pub async fn import(
    db: &Db,
    adapter: &mut ImportAdapter,
    args: ImportTransaction,
) -> Result<Entry, ImportError> {
    let mut tx = db.begin().await?;
    let entry = adapter.import_transaction(&mut tx, args, now()).await?;
    tx.commit().await?;
    Ok(entry)
}

/// The entry by id.
pub async fn entry(db: &Db, id: Uuid) -> Entry {
    sqlx::query_as("SELECT * FROM entries WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("entry")
}

/// The entry by id, as stored now.
pub async fn entry_row(db: &Db, id: Uuid) -> Entry {
    entry(db, id).await
}

pub async fn entry_row_user_modified(db: &Db, id: Uuid) -> bool {
    entry(db, id).await.user_modified
}

/// `transaction.lock_attr!(attr)`: a lock on one transaction attribute.
pub async fn set_transaction_locks(db: &Db, transaction_id: Uuid, attribute: &str) {
    sqlx::query(
        "UPDATE transactions SET locked_attributes = locked_attributes || $2, updated_at = now() WHERE id = $1",
    )
    .bind(transaction_id)
    .bind(json!({ attribute: now().to_string() }))
    .execute(db)
    .await
    .expect("lock transaction attribute");
}

/// The transaction an entry points at.
pub async fn transaction_of(db: &Db, entry: &Entry) -> Transaction {
    sqlx::query_as("SELECT * FROM transactions WHERE id = $1")
        .bind(entry.entryable_id.expect("entryable"))
        .fetch_one(db)
        .await
        .expect("transaction")
}

/// The stored transaction by id.
pub async fn transaction(db: &Db, id: Uuid) -> Transaction {
    sqlx::query_as("SELECT * FROM transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("transaction")
}

/// The entry an import stored under this external id and source.
pub async fn find_entry(db: &Db, account_id: Uuid, external_id: &str, source: &str) -> Entry {
    sqlx::query_as(
        "SELECT * FROM entries WHERE account_id = $1 AND external_id = $2 AND source = $3",
    )
    .bind(account_id)
    .bind(external_id)
    .bind(source)
    .fetch_one(db)
    .await
    .expect("entry by external id")
}

pub async fn entry_count(db: &Db, account_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM entries WHERE account_id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .expect("count")
}

/// `entry.update!(...)` followed by `entry.lock_saved_attributes!`: the given attributes locked
/// with a timestamp, the entry itself left unmodified.
pub async fn set_entry_and_lock(db: &Db, entry_id: Uuid, fields: EntryFields<'_>, locks: &[&str]) {
    let mut locked = serde_json::Map::new();
    for attr in locks {
        locked.insert((*attr).to_string(), Value::String(now().to_string()));
    }
    sqlx::query(
        "UPDATE entries SET amount = COALESCE($2, amount), date = COALESCE($3, date), \
           currency = COALESCE($4, currency), name = COALESCE($5, name), \
           locked_attributes = locked_attributes || $6, updated_at = now() WHERE id = $1",
    )
    .bind(entry_id)
    .bind(fields.amount)
    .bind(fields.date)
    .bind(fields.currency)
    .bind(fields.name)
    .bind(Value::Object(locked))
    .execute(db)
    .await
    .expect("update and lock entry");
}

/// The values `set_entry_and_lock` writes; `None` leaves a column as it is.
#[derive(Default)]
pub struct EntryFields<'a> {
    pub amount: Option<Decimal>,
    pub date: Option<NaiveDate>,
    pub currency: Option<&'a str>,
    pub name: Option<&'a str>,
}

pub async fn mark_user_modified(db: &Db, entry_id: Uuid) {
    sqlx::query("UPDATE entries SET user_modified = true, updated_at = now() WHERE id = $1")
        .bind(entry_id)
        .execute(db)
        .await
        .expect("mark user modified");
}

pub async fn set_import_locked(db: &Db, entry_id: Uuid) {
    sqlx::query("UPDATE entries SET import_locked = true, updated_at = now() WHERE id = $1")
        .bind(entry_id)
        .execute(db)
        .await
        .expect("set import locked");
}

pub async fn set_transaction_kind(db: &Db, transaction_id: Uuid, kind: &str) {
    sqlx::query("UPDATE transactions SET kind = $2 WHERE id = $1")
        .bind(transaction_id)
        .bind(kind)
        .execute(db)
        .await
        .expect("set kind");
}

/// `transaction.update!(extra: ...)` for a single top-level key.
pub async fn set_extra_key(db: &Db, transaction_id: Uuid, key: &str, value: Value) {
    sqlx::query("UPDATE transactions SET extra = extra || $2 WHERE id = $1")
        .bind(transaction_id)
        .bind(json!({ key: value }))
        .execute(db)
        .await
        .expect("set extra");
}

/// A manual, user-entered transaction: `account.entries.create!(entryable: Transaction.new)`.
pub struct ManualEntry<'a> {
    pub account_id: Uuid,
    pub date: NaiveDate,
    pub amount: Decimal,
    pub currency: &'a str,
    pub name: &'a str,
    pub created_at: Option<NaiveDateTime>,
    pub parent_entry_id: Option<Uuid>,
    pub import_id: Option<Uuid>,
}

pub async fn insert_manual_entry(db: &Db, spec: ManualEntry<'_>) -> Entry {
    let created_at = spec.created_at.unwrap_or_else(now);
    let transaction_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO transactions (id, kind, locked_attributes, created_at, updated_at) \
         VALUES ($1, 'standard', '{}', $2, $2)",
    )
    .bind(transaction_id)
    .bind(created_at)
    .execute(db)
    .await
    .expect("insert transaction");
    let entry_id: Uuid = sqlx::query_scalar(
        "INSERT INTO entries (account_id, amount, currency, date, name, entryable_type, entryable_id, \
           parent_entry_id, import_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'Transaction', $6, $7, $8, $9, $9) RETURNING id",
    )
    .bind(spec.account_id)
    .bind(spec.amount)
    .bind(spec.currency)
    .bind(spec.date)
    .bind(spec.name)
    .bind(transaction_id)
    .bind(spec.parent_entry_id)
    .bind(spec.import_id)
    .bind(created_at)
    .fetch_one(db)
    .await
    .expect("insert entry");
    entry(db, entry_id).await
}

/// `create_user_entered_transaction`: a user-entered entry whose name, date, amount and currency
/// are locked and which is marked user modified.
pub async fn create_user_entered_transaction(
    db: &Db,
    account_id: Uuid,
    date: NaiveDate,
    amount: Decimal,
    name: &str,
    created_at: Option<NaiveDateTime>,
) -> Entry {
    let manual = insert_manual_entry(
        db,
        ManualEntry {
            account_id,
            date,
            amount,
            currency: "USD",
            name,
            created_at,
            parent_entry_id: None,
            import_id: None,
        },
    )
    .await;
    set_entry_and_lock(
        db,
        manual.id,
        EntryFields::default(),
        &["name", "date", "amount", "currency"],
    )
    .await;
    mark_user_modified(db, manual.id).await;
    entry(db, manual.id).await
}

/// `Transfer.create!(inflow_transaction:, outflow_transaction:)`: a pending transfer.
pub async fn create_pending_transfer(
    db: &Db,
    inflow: Uuid,
    outflow: Uuid,
    amount: Decimal,
) -> Uuid {
    let mut tx = db.begin().await.expect("begin");
    let transfer = transfers::create(&mut tx, inflow, outflow, TransferStatus::Pending, amount)
        .await
        .expect("create transfer");
    tx.commit().await.expect("commit");
    transfer.id
}

pub async fn confirm_transfer(db: &Db, transfer_id: Uuid) {
    let mut tx = db.begin().await.expect("begin");
    transfers::confirm(&mut tx, transfer_id)
        .await
        .expect("confirm");
    tx.commit().await.expect("commit");
}

pub async fn reject_transfer(db: &Db, transfer_id: Uuid) {
    let mut tx = db.begin().await.expect("begin");
    transfers::reject(&mut tx, transfer_id)
        .await
        .expect("reject");
    tx.commit().await.expect("commit");
}

/// `transfer.update_investment_contribution!(enabled)`.
pub async fn update_investment_contribution(db: &Db, transfer_id: Uuid, enabled: bool) {
    let mut tx = db.begin().await.expect("begin");
    transfers::update_investment_contribution(&mut tx, transfer_id, enabled)
        .await
        .expect("update investment contribution");
    tx.commit().await.expect("commit");
}

/// `@family.auto_match_transfers!`.
pub async fn auto_match_transfers(db: &Db, family_id: Uuid) {
    feat_transfers::auto_match::auto_match_transfers(
        db,
        family_id,
        None,
        feat_transfers::candidates::exchange_rate_tolerance(),
    )
    .await
    .expect("auto match");
}

/// The transfer a transaction belongs to, if any.
pub async fn transfer_of(db: &Db, transaction_id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar(
        "SELECT id FROM transfers WHERE inflow_transaction_id = $1 OR outflow_transaction_id = $1 \
         ORDER BY id LIMIT 1",
    )
    .bind(transaction_id)
    .fetch_optional(db)
    .await
    .expect("transfer of")
}

pub async fn transfer_status(db: &Db, transfer_id: Uuid) -> TransferStatus {
    sqlx::query_scalar("SELECT status FROM transfers WHERE id = $1")
        .bind(transfer_id)
        .fetch_one(db)
        .await
        .expect("transfer status")
}

/// `family.investment_contributions_category`.
pub async fn investment_contributions_category(db: &Db, family_id: Uuid) -> Uuid {
    let mut tx = db.begin().await.expect("begin");
    let category = transfers::investment_contributions_category(&mut tx, family_id)
        .await
        .map_err(|error: TransferError| error.to_string())
        .expect("category");
    tx.commit().await.expect("commit");
    category.id
}

/// A trade entry on `account_id` with an external id, as `import_trade` stores one.
pub async fn insert_trade_entry(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    external_id: &str,
    source: &str,
) -> Entry {
    let trade_id: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, fee, currency, created_at, updated_at) \
         VALUES ($1, 5, 150, 0, 'USD', now(), now()) RETURNING id",
    )
    .bind(security_id)
    .fetch_one(db)
    .await
    .expect("insert trade");
    let entry_id: Uuid = sqlx::query_scalar(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, \
           external_id, source, created_at, updated_at) \
         VALUES ($1, 'Buy', $2, 750, 'USD', 'Trade', $3, $4, $5, now(), now()) RETURNING id",
    )
    .bind(account_id)
    .bind(today())
    .bind(trade_id)
    .bind(external_id)
    .bind(source)
    .fetch_one(db)
    .await
    .expect("insert trade entry");
    entry(db, entry_id).await
}

/// `Tag.create!(name:, family:)`.
pub async fn create_tag(db: &Db, family_id: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO tags (name, family_id, created_at, updated_at) VALUES ($1, $2, now(), now()) RETURNING id",
    )
    .bind(name)
    .bind(family_id)
    .fetch_one(db)
    .await
    .expect("insert tag")
}

/// `transaction.tags << tag`.
pub async fn tag_transaction(db: &Db, tag_id: Uuid, transaction_id: Uuid) {
    sqlx::query(
        "INSERT INTO taggings (tag_id, taggable_id, taggable_type, created_at, updated_at) \
         VALUES ($1, $2, 'Transaction', now(), now())",
    )
    .bind(tag_id)
    .bind(transaction_id)
    .execute(db)
    .await
    .expect("tag transaction");
}

/// `transaction.tags` as tag ids.
pub async fn tags_of(db: &Db, transaction_id: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1 ORDER BY tag_id",
    )
    .bind(transaction_id)
    .fetch_all(db)
    .await
    .expect("tags of")
}

/// A complete CSV import, the one a manual entry can belong to.
pub async fn insert_complete_import(db: &Db, family_id: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO imports (family_id, type, status, created_at, updated_at) \
         VALUES ($1, 'TransactionImport', 'complete', now(), now()) RETURNING id",
    )
    .bind(family_id)
    .fetch_one(db)
    .await
    .expect("insert import")
}

/// The `status` of a transfer as Sure stores it, for assertions on pending matches.
pub fn is_pending(status: TransferStatus) -> bool {
    status == TransferStatus::Pending
}

/// `ImportTransaction` with the arguments most tests share.
pub fn args(
    external_id: &str,
    amount: Decimal,
    date: NaiveDate,
    name: &str,
    source: &str,
) -> ImportTransaction {
    ImportTransaction::new(external_id, amount, "USD", date, name, source)
}

/// Unwraps an import error's message for assertions.
pub fn message(error: &ImportError) -> String {
    error.to_string()
}
