//! Fixtures and raw-SQL helpers shared by the transfer tests. Each test binary uses a part of it.
//!
//! The helpers stand in for Sure's test helpers: `create_transaction` (`leg`), `create_transfer`
//! (`pending_transfer`) and `EntriesTestHelper`. Writes that Sure does through models go through
//! the crate's own functions, so the tests exercise the code they port.
#![allow(dead_code)]

use chrono::{NaiveDate, NaiveDateTime};
use feat_transfers::model::{self, TransferError, TransferView};
use kernel::db::Db;
use kernel::models::{Transfer, TransferStatus};
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// The clock the fixtures' ERB dates are computed from. `Date.current` in Sure's tests is its date.
pub fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 7)
        .expect("a valid date")
        .and_hms_opt(10, 0, 0)
        .expect("a valid time")
}

/// Sure's `Date.current` in the tests.
pub fn today() -> NaiveDate {
    now().date()
}

/// A fresh database with Sure's fixtures and the locale files loaded.
pub async fn fixture_db() -> TestDb {
    kernel::i18n::ensure_loaded();
    let db = test_support::test_db().await;
    test_support::fixtures_at(&db, now())
        .await
        .expect("fixtures load");
    db
}

/// The id of a fixture label, as `accounts(:depository)` gives it.
pub fn label(name: &str) -> Uuid {
    identify(name)
}

/// `families(:dylan_family)`.
pub fn dylan_family() -> Uuid {
    label("dylan_family")
}

/// `families(:empty)`.
pub fn empty_family() -> Uuid {
    label("empty")
}

/// A transfer and its two legs, by transaction id.
#[derive(Debug, Clone, Copy)]
pub struct Pair {
    pub transfer: Uuid,
    pub inflow: Uuid,
    pub outflow: Uuid,
}

/// Inserts an account of `family_id` with its accountable row (`accountable_type`, e.g. "Crypto").
pub async fn new_account(db: &Db, family_id: Uuid, name: &str, accountable_type: &str) -> Uuid {
    let table = accountable_table(accountable_type);
    let accountable_id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {table} (created_at, updated_at) VALUES (now(), now()) RETURNING id"
    )))
    .fetch_one(db)
    .await
    .expect("accountable inserted");
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, balance, currency, accountable_id, accountable_type, \
         created_at, updated_at) \
         VALUES ($1, $2, 0, 'USD', $3, $4, now(), now()) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .bind(accountable_id)
    .bind(accountable_type)
    .fetch_one(db)
    .await
    .expect("account inserted")
}

/// Inserts a USD account of `family_id` in another currency, for conversion tests.
pub async fn new_account_in(
    db: &Db,
    family_id: Uuid,
    name: &str,
    accountable_type: &str,
    currency: &str,
) -> Uuid {
    let id = new_account(db, family_id, name, accountable_type).await;
    sqlx::query("UPDATE accounts SET currency = $2 WHERE id = $1")
        .bind(id)
        .bind(currency)
        .execute(db)
        .await
        .expect("currency set");
    id
}

fn accountable_table(accountable_type: &str) -> &'static str {
    match accountable_type {
        "Depository" => "depositories",
        "CreditCard" => "credit_cards",
        "Investment" => "investments",
        "Crypto" => "cryptos",
        "Loan" => "loans",
        "OtherLiability" => "other_liabilities",
        "OtherAsset" => "other_assets",
        other => panic!("no accountable table for {other}"),
    }
}

/// The family an account belongs to.
pub async fn family_of(db: &Db, account_id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT family_id FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .expect("account found")
}

/// Creates a transaction and its entry (Sure's `create_transaction`); returns the transaction id.
pub async fn leg(db: &Db, account_id: Uuid, amount: Decimal, date: NaiveDate, kind: &str) -> Uuid {
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (kind, created_at, updated_at) VALUES ($1, now(), now()) RETURNING id",
    )
    .bind(kind)
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    sqlx::query(
        "INSERT INTO entries (account_id, amount, currency, date, name, entryable_type, entryable_id, \
         user_modified, created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, 'Transaction', 'Transaction', $4, FALSE, now(), now())",
    )
    .bind(account_id)
    .bind(amount)
    .bind(date)
    .bind(transaction_id)
    .execute(db)
    .await
    .expect("entry inserted");
    transaction_id
}

/// Two legs of 500 out of `from` and into `to`, today, and the transfer joining them.
pub async fn transfer_between(db: &Db, from: Uuid, to: Uuid, status: TransferStatus) -> Pair {
    let outflow = leg(db, from, Decimal::from(500), today(), "standard").await;
    let inflow = leg(db, to, Decimal::from(-500), today(), "standard").await;
    let mut tx = db.begin().await.expect("transaction begins");
    let transfer = model::create(&mut tx, inflow, outflow, status, Decimal::from(500))
        .await
        .expect("transfer created");
    tx.commit().await.expect("commit");
    Pair {
        transfer: transfer.id,
        inflow,
        outflow,
    }
}

/// A pending transfer between two accounts (Sure's `create_pending_transfer`).
pub async fn pending_transfer(db: &Db, from: Uuid, to: Uuid) -> Pair {
    transfer_between(db, from, to, TransferStatus::Pending).await
}

/// The stored kind of a transaction.
pub async fn kind_of(db: &Db, transaction_id: Uuid) -> String {
    sqlx::query_scalar("SELECT kind FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("transaction found")
}

/// Sets the stored kind of a transaction, without callbacks (Sure's `update_column`).
pub async fn set_kind(db: &Db, transaction_id: Uuid, kind: &str) {
    sqlx::query("UPDATE transactions SET kind = $2 WHERE id = $1")
        .bind(transaction_id)
        .bind(kind)
        .execute(db)
        .await
        .expect("kind set");
}

/// The stored category of a transaction.
pub async fn category_of(db: &Db, transaction_id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT category_id FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("transaction found")
}

/// Sets the stored category of a transaction, without callbacks.
pub async fn set_category(db: &Db, transaction_id: Uuid, category_id: Option<Uuid>) {
    sqlx::query("UPDATE transactions SET category_id = $2 WHERE id = $1")
        .bind(transaction_id)
        .bind(category_id)
        .execute(db)
        .await
        .expect("category set");
}

/// Whether a transaction's `locked_attributes` holds `attr` (Sure's `locked?`).
pub async fn locked(db: &Db, transaction_id: Uuid, attr: &str) -> bool {
    let locks: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT locked_attributes FROM transactions WHERE id = $1")
            .bind(transaction_id)
            .fetch_one(db)
            .await
            .expect("transaction found");
    locks.is_some_and(|locks| locks.get(attr).is_some_and(|v| !v.is_null()))
}

/// Locks an attribute of a transaction (Sure's `lock_attr!`).
pub async fn lock_attr(db: &Db, transaction_id: Uuid, attr: &str) {
    sqlx::query(
        "UPDATE transactions SET locked_attributes = \
         COALESCE(locked_attributes, '{}'::jsonb) || jsonb_build_object($2::text, now()::text) \
         WHERE id = $1",
    )
    .bind(transaction_id)
    .bind(attr)
    .execute(db)
    .await
    .expect("attribute locked");
}

/// The entry of a transaction (its id and its excluded flag).
pub async fn entry_of(db: &Db, transaction_id: Uuid) -> (Uuid, bool) {
    sqlx::query_as("SELECT id, excluded FROM entries WHERE entryable_id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("entry found")
}

/// Marks an entry excluded or not, without callbacks (Sure's `update_columns`).
pub async fn set_excluded(db: &Db, transaction_id: Uuid, excluded: bool) {
    sqlx::query("UPDATE entries SET excluded = $2 WHERE entryable_id = $1")
        .bind(transaction_id)
        .bind(excluded)
        .execute(db)
        .await
        .expect("excluded set");
}

/// The `updated_at` of a transaction's entry.
pub async fn entry_updated_at(db: &Db, transaction_id: Uuid) -> chrono::NaiveDateTime {
    sqlx::query_scalar("SELECT updated_at FROM entries WHERE entryable_id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("entry found")
}

/// Moves an entry's `updated_at` back (Sure's `update_columns(updated_at: 1.day.ago)`).
pub async fn set_entry_updated_at(db: &Db, transaction_id: Uuid, at: chrono::NaiveDateTime) {
    sqlx::query("UPDATE entries SET updated_at = $2 WHERE entryable_id = $1")
        .bind(transaction_id)
        .bind(at)
        .execute(db)
        .await
        .expect("updated_at set");
}

/// The transfer row, if it still exists.
pub async fn transfer_row(db: &Db, transfer_id: Uuid) -> Option<Transfer> {
    sqlx::query_as("SELECT * FROM transfers WHERE id = $1")
        .bind(transfer_id)
        .fetch_optional(db)
        .await
        .expect("query runs")
}

/// Counts the rows of a table (`Transfer.count` and friends).
pub async fn count(db: &Db, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
        .fetch_one(db)
        .await
        .expect("count runs")
}

/// Sure's `entry.destroy` on a transaction's entry: the entry, its transaction and any transfer
/// the leg belongs to go (the `dependent: :destroy` cascade).
pub async fn destroy_entry_of(db: &Db, transaction_id: Uuid) {
    let mut tx = db.begin().await.expect("transaction begins");
    model::destroy_for_deleted_leg(&mut tx, transaction_id)
        .await
        .expect("leg cascade");
    sqlx::query("DELETE FROM entries WHERE entryable_id = $1")
        .bind(transaction_id)
        .execute(&mut *tx)
        .await
        .expect("entry deleted");
    sqlx::query("DELETE FROM transactions WHERE id = $1")
        .bind(transaction_id)
        .execute(&mut *tx)
        .await
        .expect("transaction deleted");
    tx.commit().await.expect("commit");
}

/// Adds a fee transaction of `amount` in `account_id` to a transfer (Sure's
/// `transfer.fee_transactions << entry.entryable`). Returns the fee's transaction id.
pub async fn add_fee(db: &Db, transfer_id: Uuid, account_id: Uuid, amount: Decimal) -> Uuid {
    let fee = leg(db, account_id, amount, today(), "standard").await;
    sqlx::query("UPDATE transactions SET transfer_id = $2 WHERE id = $1")
        .bind(fee)
        .bind(transfer_id)
        .execute(db)
        .await
        .expect("fee attached");
    fee
}

/// The tag ids on a transaction.
pub async fn tag_ids_of(db: &Db, transaction_id: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1 \
         ORDER BY tag_id",
    )
    .bind(transaction_id)
    .fetch_all(db)
    .await
    .expect("taggings read")
}

/// Loads a transfer with its legs, outside any caller transaction.
pub async fn view(db: &Db, transfer_id: Uuid) -> TransferView {
    let mut tx = db.begin().await.expect("transaction begins");
    let view = model::load(&mut tx, transfer_id)
        .await
        .expect("transfer loads");
    tx.commit().await.expect("commit");
    view
}

/// Runs `Transfer#confirm!` in its own transaction.
pub async fn confirm(db: &Db, transfer_id: Uuid) -> Result<Transfer, TransferError> {
    let mut tx = db.begin().await?;
    let transfer = model::confirm(&mut tx, transfer_id).await?;
    tx.commit().await?;
    Ok(transfer)
}

/// Runs `Transfer#reject!` in its own transaction.
pub async fn reject(db: &Db, transfer_id: Uuid) -> Result<(), TransferError> {
    let mut tx = db.begin().await?;
    model::reject(&mut tx, transfer_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Runs `Transfer#destroy!` in its own transaction.
pub async fn destroy(db: &Db, transfer_id: Uuid) -> Result<(), TransferError> {
    let mut tx = db.begin().await?;
    model::destroy(&mut tx, transfer_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Runs `update_investment_contribution!` in its own transaction.
pub async fn update_investment_contribution(
    db: &Db,
    transfer_id: Uuid,
    enabled: bool,
) -> Result<bool, TransferError> {
    let mut tx = db.begin().await?;
    let changed = model::update_investment_contribution(&mut tx, transfer_id, enabled).await?;
    tx.commit().await?;
    Ok(changed)
}

/// Commits a transaction the test opened, failing the test if the commit does.
pub async fn commit(tx: Transaction<'_, Postgres>) {
    tx.commit().await.expect("commit");
}
