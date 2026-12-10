//! Raw-SQL helpers for the WS-23a engine tests (classifier, search, price change). They stand in
//! for the Rails test helpers the Sure tests use (`create!` on series, occurrences, allocations and
//! entries), so the code under test is the crate's own.
#![allow(dead_code)]

use chrono::{Datelike, NaiveDate, NaiveDateTime, Utc};
use kernel::db::Db;
use kernel::models::{Account, Entry, RecurringPriceChange, RecurringTransaction};
use rust_decimal::Decimal;
use uuid::Uuid;

/// The write timestamp for rows the test creates.
pub fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

pub fn dec(text: &str) -> Decimal {
    text.parse().expect("a decimal literal")
}

pub async fn account(db: &Db, account_id: Uuid) -> Account {
    sqlx::query_as("SELECT * FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .expect("account found")
}

/// What Sure's `family.recurring_transactions.create!` is given in these tests.
pub struct SeriesSpec<'a> {
    pub name: &'a str,
    pub account_id: Uuid,
    pub amount: Decimal,
    pub manual: bool,
    pub due: NaiveDate,
}

/// A USD active series due on `spec.due`, with Sure's column defaults.
pub async fn insert_series(db: &Db, family_id: Uuid, spec: SeriesSpec<'_>) -> RecurringTransaction {
    sqlx::query_as(
        "INSERT INTO recurring_transactions \
         (family_id, account_id, name, amount, currency, expected_day_of_month, anchor_date, \
          last_occurrence_date, next_expected_date, status, manual, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'USD', $5, $6, $6, $6, 'active', $7, $8, $8) \
         RETURNING *",
    )
    .bind(family_id)
    .bind(spec.account_id)
    .bind(spec.name)
    .bind(spec.amount)
    .bind(spec.due.day() as i32)
    .bind(spec.due)
    .bind(spec.manual)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("series inserted")
}

pub async fn series(db: &Db, series_id: Uuid) -> RecurringTransaction {
    sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1")
        .bind(series_id)
        .fetch_one(db)
        .await
        .expect("series found")
}

pub async fn family_series_ids(db: &Db, family_id: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT id FROM recurring_transactions WHERE family_id = $1 ORDER BY id")
        .bind(family_id)
        .fetch_all(db)
        .await
        .expect("series listed")
}

/// Sure's `family.recurring_transactions.destroy_all`, children first.
pub async fn clear_series(db: &Db, family_id: Uuid) {
    let mut tx = db.begin().await.expect("transaction begins");
    for sql in [
        "DELETE FROM recurring_price_changes WHERE recurring_transaction_id IN \
         (SELECT id FROM recurring_transactions WHERE family_id = $1)",
        "DELETE FROM recurring_match_rejections WHERE recurring_transaction_id IN \
         (SELECT id FROM recurring_transactions WHERE family_id = $1)",
        "DELETE FROM recurring_allocations WHERE recurring_occurrence_id IN \
         (SELECT id FROM recurring_occurrences WHERE family_id = $1)",
        "DELETE FROM recurring_occurrences WHERE family_id = $1",
        "DELETE FROM recurrence_rules WHERE recurring_transaction_id IN \
         (SELECT id FROM recurring_transactions WHERE family_id = $1)",
        "UPDATE recurring_transactions SET replaced_by_id = NULL WHERE family_id = $1",
        "DELETE FROM recurring_transactions WHERE family_id = $1",
    ] {
        sqlx::query(sql)
            .bind(family_id)
            .execute(&mut *tx)
            .await
            .expect("series cleared");
    }
    tx.commit().await.expect("commit");
}

pub async fn price_changes(db: &Db, series_id: Uuid) -> Vec<RecurringPriceChange> {
    sqlx::query_as(
        "SELECT * FROM recurring_price_changes WHERE recurring_transaction_id = $1 \
         ORDER BY effective_on, id",
    )
    .bind(series_id)
    .fetch_all(db)
    .await
    .expect("price changes listed")
}

/// An occurrence of `series_id` due on `due`, still scheduled. Returns its id.
pub async fn insert_occurrence(db: &Db, family_id: Uuid, series_id: Uuid, due: NaiveDate) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO recurring_occurrences \
         (family_id, recurring_transaction_id, original_due_on, due_on, currency, status, \
          created_at, updated_at) \
         VALUES ($1, $2, $3, $3, 'USD', 'scheduled', $4, $4) RETURNING id",
    )
    .bind(family_id)
    .bind(series_id)
    .bind(due)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("occurrence inserted")
}

/// An allocation of `amount` on an occurrence, in the given state and source.
pub async fn insert_allocation(
    db: &Db,
    occurrence_id: Uuid,
    amount: Decimal,
    entry_id: Option<Uuid>,
    state: &str,
    source: &str,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO recurring_allocations \
         (recurring_occurrence_id, allocated_amount, currency, entry_id, state, source, \
          created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $4, $5, $6, $6) RETURNING id",
    )
    .bind(occurrence_id)
    .bind(amount)
    .bind(entry_id)
    .bind(state)
    .bind(source)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("allocation inserted")
}

/// Closes an occurrence as paid, the way the allocator does once a settlement covers it.
pub async fn mark_paid(db: &Db, occurrence_id: Uuid) {
    sqlx::query(
        "UPDATE recurring_occurrences SET status = 'paid', closed_at = $2, closed_source = 'user', \
         updated_at = $2 WHERE id = $1",
    )
    .bind(occurrence_id)
    .bind(now())
    .execute(db)
    .await
    .expect("occurrence paid");
}

/// A transaction and its entry on `account_id`, dated `date`. Returns the entry row.
pub async fn insert_entry(
    db: &Db,
    account_id: Uuid,
    amount: Decimal,
    name: &str,
    date: NaiveDate,
) -> Entry {
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (kind, created_at, updated_at) VALUES ('standard', $1, $1) \
         RETURNING id",
    )
    .bind(now())
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    sqlx::query_as(
        "INSERT INTO entries (account_id, amount, currency, date, name, entryable_type, \
         entryable_id, user_modified, created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $4, 'Transaction', $5, FALSE, $6, $6) RETURNING *",
    )
    .bind(account_id)
    .bind(amount)
    .bind(date)
    .bind(name)
    .bind(transaction_id)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("entry inserted")
}
