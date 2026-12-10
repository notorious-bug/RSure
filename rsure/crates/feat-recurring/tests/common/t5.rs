//! Raw-SQL helpers for the WS-23a allocator and occurrence tests. They stand in for the Rails
//! test helpers Sure's tests use (`create!` on series, occurrences, entries, splits), so the code
//! under test is the crate's own.
#![allow(dead_code)]

use chrono::{Datelike, Duration, Months, NaiveDate, NaiveDateTime, Utc};
use feat_recurring::engine::occurrence_generator::Clock;
use kernel::db::Db;
use kernel::models::{
    Entry, RecurringAllocation, RecurringOccurrence, RecurringTransaction, Transaction,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::common::today;

/// The write clock of a call: `today` is the family's date, `now` the real time, so rows written by
/// successive calls order by `created_at` as they do in Sure.
pub fn clock() -> Clock {
    Clock {
        today: today(),
        now: Utc::now().naive_utc(),
    }
}

pub fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

pub fn dec(text: &str) -> Decimal {
    text.parse().expect("a decimal literal")
}

/// `(Date.current + months).beginning_of_month + days`, as the Sure tests write due dates.
pub fn month_offset(months: u32, days: i64) -> NaiveDate {
    let base = today() + Months::new(months);
    base.with_day(1).expect("first of month") + Duration::days(days)
}

/// The series of a family, as `family.recurring_transactions.create!` makes it: a manual active bill
/// on `account_id`, due on day `due_day` of the month. Returns the series id.
pub async fn series(
    db: &Db,
    family_id: Uuid,
    name: &str,
    account_id: Option<Uuid>,
    amount: Decimal,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO recurring_transactions \
         (family_id, account_id, name, amount, currency, bill_type, status, manual, dedup_scope, \
          expected_day_of_month, anchor_date, last_occurrence_date, next_expected_date, \
          amount_tolerance_pct, matcher_hints, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'USD', 'bill', 'active', TRUE, $5, 29, $6, $6, $6, 7.5, '{}', $7, $7) \
         RETURNING id",
    )
    .bind(family_id)
    .bind(account_id)
    .bind(name)
    .bind(amount)
    .bind(format!("{name}-{}", Uuid::new_v4()))
    .bind(today())
    .bind(now())
    .fetch_one(db)
    .await
    .expect("series inserted")
}

/// The series row.
pub async fn series_row(db: &Db, id: Uuid) -> RecurringTransaction {
    sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("series found")
}

pub async fn set_series_status(db: &Db, id: Uuid, status: &str) {
    sqlx::query("UPDATE recurring_transactions SET status = $2, updated_at = $3 WHERE id = $1")
        .bind(id)
        .bind(status)
        .bind(now())
        .execute(db)
        .await
        .expect("series status set");
}

pub async fn set_series_amount(db: &Db, id: Uuid, amount: Decimal) {
    sqlx::query("UPDATE recurring_transactions SET amount = $2, updated_at = $3 WHERE id = $1")
        .bind(id)
        .bind(amount)
        .bind(now())
        .execute(db)
        .await
        .expect("series amount set");
}

pub async fn set_series_name(db: &Db, id: Uuid, name: &str) {
    sqlx::query("UPDATE recurring_transactions SET name = $2, updated_at = $3 WHERE id = $1")
        .bind(id)
        .bind(name)
        .bind(now())
        .execute(db)
        .await
        .expect("series name set");
}

pub async fn set_series_hints(db: &Db, id: Uuid, hints: Value) {
    sqlx::query(
        "UPDATE recurring_transactions SET matcher_hints = $2, updated_at = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(hints)
    .bind(now())
    .execute(db)
    .await
    .expect("series hints set");
}

pub async fn set_series_strategy(db: &Db, id: Uuid, strategy: &str) {
    sqlx::query(
        "UPDATE recurring_transactions SET amount_strategy = $2, updated_at = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(strategy)
    .bind(now())
    .execute(db)
    .await
    .expect("series strategy set");
}

pub async fn set_series_account(db: &Db, id: Uuid, account_id: Option<Uuid>) {
    sqlx::query("UPDATE recurring_transactions SET account_id = $2, updated_at = $3 WHERE id = $1")
        .bind(id)
        .bind(account_id)
        .bind(now())
        .execute(db)
        .await
        .expect("series account set");
}

pub async fn set_series_category(db: &Db, id: Uuid, category_id: Option<Uuid>) {
    sqlx::query(
        "UPDATE recurring_transactions SET category_id = $2, updated_at = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(category_id)
    .bind(now())
    .execute(db)
    .await
    .expect("series category set");
}

/// An occurrence of `series_id` due on `due`, with an optional frozen amount. Returns its id.
pub async fn insert_occurrence(
    db: &Db,
    family_id: Uuid,
    series_id: Uuid,
    due: NaiveDate,
    expected: Option<Decimal>,
    status: &str,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO recurring_occurrences \
         (family_id, recurring_transaction_id, original_due_on, due_on, currency, expected_amount, \
          status, created_at, updated_at) \
         VALUES ($1, $2, $3, $3, 'USD', $4, $5, $6, $6) RETURNING id",
    )
    .bind(family_id)
    .bind(series_id)
    .bind(due)
    .bind(expected)
    .bind(status)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("occurrence inserted")
}

pub async fn occurrence(db: &Db, id: Uuid) -> RecurringOccurrence {
    sqlx::query_as("SELECT * FROM recurring_occurrences WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("occurrence found")
}

pub async fn set_occurrence_expected(db: &Db, id: Uuid, expected: Option<Decimal>) {
    sqlx::query(
        "UPDATE recurring_occurrences SET expected_amount = $2, updated_at = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(expected)
    .bind(now())
    .execute(db)
    .await
    .expect("occurrence expected set");
}

/// A transaction and its entry on `account_id`, dated `date`, in `currency`. The transaction is of
/// kind `standard`.
pub async fn insert_entry(
    db: &Db,
    account_id: Uuid,
    date: NaiveDate,
    amount: Decimal,
    currency: &str,
    name: &str,
) -> Entry {
    let transaction_id = insert_transaction(db, None, "standard").await;
    sqlx::query_as(
        "INSERT INTO entries (account_id, amount, currency, date, name, entryable_type, \
         entryable_id, user_modified, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'Transaction', $6, FALSE, $7, $7) RETURNING *",
    )
    .bind(account_id)
    .bind(amount)
    .bind(currency)
    .bind(date)
    .bind(name)
    .bind(transaction_id)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("entry inserted")
}

async fn insert_transaction(db: &Db, category_id: Option<Uuid>, kind: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO transactions (category_id, kind, created_at, updated_at) \
         VALUES ($1, $2, $3, $3) RETURNING id",
    )
    .bind(category_id)
    .bind(kind)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("transaction inserted")
}

pub async fn entry(db: &Db, id: Uuid) -> Entry {
    sqlx::query_as("SELECT * FROM entries WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("entry found")
}

/// The transaction behind an entry.
pub async fn transaction_of(db: &Db, entry: &Entry) -> Transaction {
    sqlx::query_as("SELECT * FROM transactions WHERE id = $1")
        .bind(entry.entryable_id.expect("entry has a transaction"))
        .fetch_one(db)
        .await
        .expect("transaction found")
}

pub async fn set_transaction_kind(db: &Db, entry: &Entry, kind: &str) {
    sqlx::query("UPDATE transactions SET kind = $2, updated_at = $3 WHERE id = $1")
        .bind(entry.entryable_id)
        .bind(kind)
        .bind(now())
        .execute(db)
        .await
        .expect("transaction kind set");
}

pub async fn set_transaction_category(db: &Db, entry: &Entry, category_id: Option<Uuid>) {
    sqlx::query("UPDATE transactions SET category_id = $2 WHERE id = $1")
        .bind(entry.entryable_id)
        .bind(category_id)
        .execute(db)
        .await
        .expect("transaction category set");
}

/// `entry.transaction.lock_attr!(:category_id)`.
pub async fn lock_transaction_category(db: &Db, entry: &Entry) {
    sqlx::query("UPDATE transactions SET locked_attributes = $2 WHERE id = $1")
        .bind(entry.entryable_id)
        .bind(json!({ "category_id": now().to_string() }))
        .execute(db)
        .await
        .expect("transaction locked");
}

/// The source of the `data_enrichments` row of a transaction attribute, if any.
pub async fn enrichment_source(db: &Db, transaction_id: Uuid, attribute: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT source FROM data_enrichments \
         WHERE enrichable_type = 'Transaction' AND enrichable_id = $1 AND attribute_name = $2",
    )
    .bind(transaction_id)
    .bind(attribute)
    .fetch_optional(db)
    .await
    .expect("enrichment read")
}

pub async fn enrichment_count(db: &Db, transaction_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM data_enrichments WHERE enrichable_id = $1")
        .bind(transaction_id)
        .fetch_one(db)
        .await
        .expect("enrichment count")
}

pub async fn create_category(db: &Db, family_id: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO categories (family_id, name, color, lucide_icon, created_at, updated_at) \
         VALUES ($1, $2, '#e99537', 'house', $3, $3) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("category inserted")
}

/// `ExchangeRate.create!` with the EUR-to-USD style pair the tests use.
pub async fn exchange_rate(db: &Db, from: &str, to: &str, rate: Decimal, date: NaiveDate) {
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, rate, date, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $5)",
    )
    .bind(from)
    .bind(to)
    .bind(rate)
    .bind(date)
    .bind(now())
    .execute(db)
    .await
    .expect("exchange rate inserted");
}

/// `ExchangeRate.delete_all`.
pub async fn delete_exchange_rates(db: &Db) {
    sqlx::query("DELETE FROM exchange_rates")
        .execute(db)
        .await
        .expect("exchange rates deleted");
}

/// One part of a split (`Entry#split!`'s split attributes).
pub struct Part<'a> {
    pub name: &'a str,
    pub amount: Decimal,
    pub category_id: Option<Uuid>,
    pub excluded: bool,
    pub kind: Option<&'a str>,
}

impl<'a> Part<'a> {
    pub fn new(name: &'a str, amount: Decimal) -> Self {
        Self {
            name,
            amount,
            category_id: None,
            excluded: false,
            kind: None,
        }
    }
}

/// `entry.split!(parts)`: children carry the parent's account, date and currency, and the parent is
/// excluded afterwards. Returns the children in order.
pub async fn split(db: &Db, parent: &Entry, parts: &[Part<'_>]) -> Vec<Entry> {
    let parent_kind: String = sqlx::query_scalar("SELECT kind FROM transactions WHERE id = $1")
        .bind(parent.entryable_id)
        .fetch_one(db)
        .await
        .expect("parent kind");
    let mut children = Vec::with_capacity(parts.len());
    for part in parts {
        let transaction_id = insert_transaction(db, part.category_id, &parent_kind).await;
        if let Some(kind) = part.kind {
            sqlx::query("UPDATE transactions SET kind = $2 WHERE id = $1")
                .bind(transaction_id)
                .bind(kind)
                .execute(db)
                .await
                .expect("part kind set");
        }
        let child: Entry = sqlx::query_as(
            "INSERT INTO entries (account_id, amount, currency, date, name, excluded, parent_entry_id, \
             entryable_type, entryable_id, user_modified, created_at, updated_at) \
             SELECT account_id, $2, currency, date, $3, $4, $5, 'Transaction', $6, FALSE, $7, $7 \
             FROM entries WHERE id = $1 RETURNING *",
        )
        .bind(parent.id)
        .bind(part.amount)
        .bind(part.name)
        .bind(part.excluded)
        .bind(parent.id)
        .bind(transaction_id)
        .bind(now())
        .fetch_one(db)
        .await
        .expect("child entry inserted");
        children.push(child);
    }
    sqlx::query("UPDATE entries SET excluded = TRUE, updated_at = $2 WHERE id = $1")
        .bind(parent.id)
        .bind(now())
        .execute(db)
        .await
        .expect("parent excluded");
    children
}

/// `pay_bill`: the entry that pays `series_id` on `date`, and the paid occurrence it settles. The
/// entry takes `category_id` when given.
pub async fn pay_bill(
    db: &Db,
    family_id: Uuid,
    series_id: Uuid,
    account_id: Uuid,
    date: NaiveDate,
    amount: Decimal,
    category_id: Option<Uuid>,
) -> Entry {
    let transaction_id = insert_transaction(db, category_id, "standard").await;
    let entry: Entry = sqlx::query_as(
        "INSERT INTO entries (account_id, amount, currency, date, name, entryable_type, entryable_id, \
         user_modified, created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, 'Bill payment', 'Transaction', $4, FALSE, $5, $5) RETURNING *",
    )
    .bind(account_id)
    .bind(amount)
    .bind(date)
    .bind(transaction_id)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("payment entry inserted");
    // A paid cycle needs its closed stamp; the `closed_state` check constraint rejects it otherwise.
    let occurrence_id: Uuid = sqlx::query_scalar(
        "INSERT INTO recurring_occurrences \
         (family_id, recurring_transaction_id, original_due_on, due_on, currency, expected_amount, \
          status, closed_at, closed_source, created_at, updated_at) \
         VALUES ($1, $2, $3, $3, 'USD', $4, 'paid', $5, 'auto', $5, $5) RETURNING id",
    )
    .bind(family_id)
    .bind(series_id)
    .bind(date)
    .bind(amount)
    .bind(now())
    .fetch_one(db)
    .await
    .expect("paid occurrence inserted");
    sqlx::query(
        "INSERT INTO recurring_allocations (recurring_occurrence_id, entry_id, allocated_amount, currency, \
         state, source, paid_on, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', 'confirmed', 'auto_matched', $4, $5, $5)",
    )
    .bind(occurrence_id)
    .bind(entry.id)
    .bind(amount)
    .bind(date)
    .bind(now())
    .execute(db)
    .await
    .expect("payment allocation inserted");
    entry
}

/// `expect_bill`: a scheduled occurrence of `series_id` due on `due`, with an expected amount.
pub async fn expect_bill(
    db: &Db,
    family_id: Uuid,
    series_id: Uuid,
    due: NaiveDate,
    amount: Decimal,
) -> Uuid {
    insert_occurrence(db, family_id, series_id, due, Some(amount), "scheduled").await
}

pub async fn allocations_of(db: &Db, occurrence_id: Uuid) -> Vec<RecurringAllocation> {
    sqlx::query_as(
        "SELECT * FROM recurring_allocations WHERE recurring_occurrence_id = $1 ORDER BY created_at, id",
    )
    .bind(occurrence_id)
    .fetch_all(db)
    .await
    .expect("allocations listed")
}

pub async fn allocations_for_entry(db: &Db, entry_id: Uuid) -> Vec<RecurringAllocation> {
    sqlx::query_as(
        "SELECT * FROM recurring_allocations WHERE entry_id = $1 ORDER BY created_at, id",
    )
    .bind(entry_id)
    .fetch_all(db)
    .await
    .expect("allocations listed")
}

/// `@occurrence.allocations.destroy_all`.
pub async fn delete_allocations(db: &Db, occurrence_id: Uuid) {
    sqlx::query("DELETE FROM recurring_allocations WHERE recurring_occurrence_id = $1")
        .bind(occurrence_id)
        .execute(db)
        .await
        .expect("allocations deleted");
}

/// A raw allocation (`allocations.create!`), for tests that need a row the allocator did not write.
pub async fn insert_allocation(
    db: &Db,
    occurrence_id: Uuid,
    amount: Decimal,
    state: &str,
    source: &str,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO recurring_allocations (recurring_occurrence_id, allocated_amount, currency, state, \
         source, paid_on, created_at, updated_at) \
         VALUES ($1, $2, 'USD', $3, $4, $5, $6, $6) RETURNING id",
    )
    .bind(occurrence_id)
    .bind(amount)
    .bind(state)
    .bind(source)
    .bind(today())
    .bind(now())
    .fetch_one(db)
    .await
    .expect("allocation inserted")
}

/// A transfer whose inflow leg is `inflow` and outflow leg is `outflow`, both transactions.
pub async fn insert_transfer(db: &Db, inflow: &Entry, outflow: &Entry) {
    sqlx::query(
        "INSERT INTO transfers (amount, inflow_transaction_id, outflow_transaction_id, status, created_at, updated_at) \
         VALUES (100, $1, $2, 'confirmed', $3, $3)",
    )
    .bind(inflow.entryable_id)
    .bind(outflow.entryable_id)
    .bind(now())
    .execute(db)
    .await
    .expect("transfer inserted");
}

/// `family.update!(investment_contributions_as_spending: value)`.
pub async fn set_investing_is_spending(db: &Db, family_id: Uuid, value: bool) {
    sqlx::query("UPDATE families SET investment_contributions_as_spending = $2 WHERE id = $1")
        .bind(family_id)
        .bind(value)
        .execute(db)
        .await
        .expect("family updated");
}

pub async fn set_series_manual(db: &Db, id: Uuid, manual: bool) {
    sqlx::query("UPDATE recurring_transactions SET manual = $2, updated_at = $3 WHERE id = $1")
        .bind(id)
        .bind(manual)
        .bind(now())
        .execute(db)
        .await
        .expect("series manual set");
}

/// The price changes recorded for a series, oldest first.
pub async fn price_changes(db: &Db, series_id: Uuid) -> Vec<kernel::models::RecurringPriceChange> {
    sqlx::query_as(
        "SELECT * FROM recurring_price_changes WHERE recurring_transaction_id = $1 \
         ORDER BY effective_on, id",
    )
    .bind(series_id)
    .fetch_all(db)
    .await
    .expect("price changes listed")
}

/// `entry.destroy!`: the entry row goes; the allocations it paid keep their amount.
pub async fn delete_entry(db: &Db, entry_id: Uuid) {
    sqlx::query("DELETE FROM entries WHERE id = $1")
        .bind(entry_id)
        .execute(db)
        .await
        .expect("entry deleted");
}
