//! Fixtures for the bill-dialog ports (WS-23b, task P1b): merchants, entries with a merchant, notes,
//! a kind or the excluded flag, and the confirmed allocations the picker's chip reads. The helpers in
//! `p1` cover the rest.
#![allow(dead_code)]

use chrono::{NaiveDate, Utc};
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

/// A family merchant (`@family.merchants.create!(name:)`).
pub async fn merchant(db: &Db, family_id: Uuid, name: &str) -> Uuid {
    let now = Utc::now().naive_utc();
    sqlx::query_scalar(
        "INSERT INTO merchants (family_id, name, type, created_at, updated_at) \
         VALUES ($1, $2, 'FamilyMerchant', $3, $3) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("merchant inserted")
}

/// What a test sets on an entry: `account.entries.create!(date:, amount:, name:, entryable: Transaction.new(...))`.
pub struct EntrySpec<'a> {
    pub account: Uuid,
    pub name: &'a str,
    pub amount: Decimal,
    pub currency: &'a str,
    pub date: NaiveDate,
    pub merchant: Option<Uuid>,
    pub category: Option<Uuid>,
    pub kind: &'a str,
    pub notes: Option<&'a str>,
    pub excluded: bool,
}

impl<'a> EntrySpec<'a> {
    /// A USD standard transaction dated today, as the picker tests create them.
    pub fn today(account: Uuid, name: &'a str, amount: Decimal) -> Self {
        Self {
            account,
            name,
            amount,
            currency: "USD",
            date: kernel::period::today_in("UTC"),
            merchant: None,
            category: None,
            kind: "standard",
            notes: None,
            excluded: false,
        }
    }
}

/// Inserts a transaction and its entry, and returns the entry id.
pub async fn insert_entry(db: &Db, spec: EntrySpec<'_>) -> Uuid {
    let now = Utc::now().naive_utc();
    let transaction_id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (category_id, merchant_id, kind, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $4) RETURNING id",
    )
    .bind(spec.category)
    .bind(spec.merchant)
    .bind(spec.kind)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("transaction inserted");
    sqlx::query_scalar(
        "INSERT INTO entries \
         (account_id, amount, currency, date, name, notes, excluded, entryable_id, entryable_type, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'Transaction', $9, $9) RETURNING id",
    )
    .bind(spec.account)
    .bind(spec.amount)
    .bind(spec.currency)
    .bind(spec.date)
    .bind(spec.name)
    .bind(spec.notes)
    .bind(spec.excluded)
    .bind(transaction_id)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("entry inserted")
}

/// The columns a test sets on a series it inserts directly (`recurring_transactions.create!`).
pub struct SeriesInsert<'a> {
    pub family_id: Uuid,
    pub name: Option<&'a str>,
    pub account: Option<Uuid>,
    pub merchant: Option<Uuid>,
    pub amount: Decimal,
    pub bill_type: &'a str,
    pub status: &'a str,
    pub manual: bool,
    pub expected_day: i32,
    pub last_occurrence: NaiveDate,
    pub next_expected: NaiveDate,
    pub dedup_scope: Option<String>,
    pub occurrence_count: i32,
    pub payment_url: Option<&'a str>,
    pub anchor_date: Option<NaiveDate>,
}

impl<'a> SeriesInsert<'a> {
    /// A manual active bill of USD 25 due on the 5th, paid last month and next due in five days.
    pub fn bill(family_id: Uuid, name: &'a str) -> Self {
        let today = kernel::period::today_in("UTC");
        Self {
            family_id,
            name: Some(name),
            account: None,
            merchant: None,
            amount: Decimal::from(25),
            bill_type: "bill",
            status: "active",
            manual: true,
            expected_day: 5,
            last_occurrence: today - chrono::Months::new(1),
            next_expected: today + chrono::Duration::days(5),
            dedup_scope: None,
            occurrence_count: 0,
            payment_url: None,
            anchor_date: None,
        }
    }
}

/// Inserts a series row as the tests set it up (no occurrences are generated).
pub async fn insert_series(db: &Db, spec: SeriesInsert<'_>) -> Uuid {
    let now = Utc::now().naive_utc();
    let dedup = spec
        .dedup_scope
        .clone()
        .or_else(|| spec.name.map(str::to_string))
        .unwrap_or_else(|| format!("merchant:{}", spec.merchant.unwrap_or_default()));
    sqlx::query_scalar(
        "INSERT INTO recurring_transactions \
         (family_id, account_id, merchant_id, name, amount, currency, bill_type, dedup_scope, \
          expected_day_of_month, last_occurrence_date, next_expected_date, status, payment_url, \
          manual, occurrence_count, anchor_date, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'USD', $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $16) \
         RETURNING id",
    )
    .bind(spec.family_id)
    .bind(spec.account)
    .bind(spec.merchant)
    .bind(spec.name)
    .bind(spec.amount)
    .bind(spec.bill_type)
    .bind(dedup)
    .bind(spec.expected_day)
    .bind(spec.last_occurrence)
    .bind(spec.next_expected)
    .bind(spec.status)
    .bind(spec.payment_url)
    .bind(spec.manual)
    .bind(spec.occurrence_count)
    .bind(spec.anchor_date)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("series inserted")
}

/// The id of the first occurrence of a series, by due date.
pub async fn first_occurrence(db: &Db, series_id: Uuid) -> Uuid {
    sqlx::query_scalar(
        "SELECT id FROM recurring_occurrences WHERE recurring_transaction_id = $1 ORDER BY due_on LIMIT 1",
    )
    .bind(series_id)
    .fetch_one(db)
    .await
    .expect("an occurrence")
}

/// A confirmed allocation of `entry_id` to `occurrence_id`, as `occurrence.allocations.create!`.
pub async fn confirmed_allocation(
    db: &Db,
    occurrence_id: Uuid,
    entry_id: Uuid,
    amount: Decimal,
) -> Uuid {
    let now = Utc::now().naive_utc();
    sqlx::query_scalar(
        "INSERT INTO recurring_allocations \
         (recurring_occurrence_id, entry_id, allocated_amount, currency, source, state, paid_on, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', 'user_confirmed', 'confirmed', NULL, $4, $4) RETURNING id",
    )
    .bind(occurrence_id)
    .bind(entry_id)
    .bind(amount)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("allocation inserted")
}

/// The stored status of an occurrence (`scheduled`, `paid`, ...).
pub async fn occurrence_status(db: &Db, occurrence_id: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM recurring_occurrences WHERE id = $1")
        .bind(occurrence_id)
        .fetch_one(db)
        .await
        .expect("occurrence row")
}

/// The name and arguments of the jobs waiting in the queue for a series.
pub async fn pending_backfill_jobs(db: &Db, series_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM rsure_jobs WHERE name = 'BackfillRecurringHistoryJob' AND state = 'pending' \
         AND args->>'series_id' = $1::text",
    )
    .bind(series_id)
    .fetch_one(db)
    .await
    .expect("job count")
}
