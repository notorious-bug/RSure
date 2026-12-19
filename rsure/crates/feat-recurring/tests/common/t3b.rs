//! WS-23 T3b test helpers: the clock a Sure test runs at, and the rows Sure's test helpers create
//! (families, accounts, merchants, categories, transactions with their entries, transfers,
//! allocations, price changes, rejections). Series are written through the real service functions.
#![allow(dead_code)]

use chrono::{Datelike, NaiveDate, Utc};
use feat_recurring::engine::occurrence_generator::Clock;
use feat_recurring::engine::series_create;
use kernel::db::Db;
use kernel::models::{
    AllocationSource, BillType, EndMode, PriceChangeSource, RecurringOccurrence, RecurringStatus,
    RecurringTransaction, WeekendAdjust,
};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::common::{label, today};

/// The clock of a test at the real date (`Date.current`).
pub fn clock() -> Clock {
    clock_on(today())
}

/// The clock of a test that travels to `day` (Sure's `travel_to`).
pub fn clock_on(day: NaiveDate) -> Clock {
    Clock {
        today: day,
        now: Utc::now().naive_utc(),
    }
}

/// `n.months.ago.beginning_of_month + d.days`: a day of the month `months_ago` before this one.
pub fn month_ago_on(months_ago: u32, day: u32) -> NaiveDate {
    let current = today();
    let first =
        NaiveDate::from_ymd_opt(current.year(), current.month(), 1).expect("first of month");
    let shifted = first
        .checked_sub_months(chrono::Months::new(months_ago))
        .expect("month in range");
    shifted.with_day(day).expect("day exists in month")
}

/// `n.months.from_now`, as a date.
pub fn months_from_now(months: u32) -> NaiveDate {
    today()
        .checked_add_months(chrono::Months::new(months))
        .expect("month in range")
}

/// The fixture id of a family, account, merchant or category label.
pub fn fixture(name: &str) -> Uuid {
    label(name)
}

/// Sure's `build_recurring` defaults: an active, non-manual bill of 29.99 on the 15th, paid from the
/// depository account, merchant Netflix, due a month from now. Callers override what a test varies.
pub fn draft(family: Uuid) -> RecurringTransaction {
    let now = Utc::now().naive_utc();
    RecurringTransaction {
        id: Uuid::new_v4(),
        account_id: Some(fixture("depository")),
        amount: Decimal::new(2999, 2),
        amount_strategy: kernel::models::AmountStrategy::Fixed,
        amount_tolerance_pct: Decimal::new(75, 1),
        anchor_date: None,
        autopay: false,
        bill_type: BillType::Bill,
        cancelled_on: None,
        category_id: None,
        created_at: now,
        currency: "USD".to_owned(),
        declared_on: None,
        dedup_scope: String::new(),
        destination_account_id: None,
        end_after_count: None,
        end_mode: EndMode::Never,
        end_on: None,
        expected_amount_avg: None,
        expected_amount_max: None,
        expected_amount_min: None,
        expected_day_of_month: 15,
        family_id: family,
        holiday_calendar: None,
        last_occurrence_date: today(),
        manual: false,
        match_days_early: 2,
        match_days_late: 7,
        matcher_hints: serde_json::json!({}),
        merchant_id: Some(fixture("netflix")),
        name: None,
        next_expected_date: months_from_now(1),
        notes: None,
        notify_days_before: None,
        occurrence_count: 0,
        overdue_grace_days: None,
        payment_url: None,
        renews_on: None,
        replaced_by_id: None,
        status: RecurringStatus::Active,
        trial_ends_on: None,
        upcoming_window_days: None,
        updated_at: now,
        weekend_adjust: WeekendAdjust::None,
    }
}

/// Saves a new series with no rules (the implicit monthly cadence) and returns the stored row.
pub async fn create(db: &Db, family_series: RecurringTransaction) -> RecurringTransaction {
    let mut row = family_series;
    series_create::create(db, clock(), &mut row, &[])
        .await
        .expect("series creates");
    row
}

/// Creates a series at a given clock (for travelled tests).
pub async fn create_at(
    db: &Db,
    clock: Clock,
    family_series: RecurringTransaction,
) -> RecurringTransaction {
    let mut row = family_series;
    series_create::create(db, clock, &mut row, &[])
        .await
        .expect("series creates");
    row
}

/// Sure's `update!(attributes)` at the real date.
pub async fn update(
    db: &Db,
    id: Uuid,
    change: impl FnOnce(&mut RecurringTransaction),
) -> RecurringTransaction {
    series_create::update(db, clock(), id, change)
        .await
        .expect("series updates")
}

/// Sure's `update!` at a given clock.
pub async fn update_at(
    db: &Db,
    clock: Clock,
    id: Uuid,
    change: impl FnOnce(&mut RecurringTransaction),
) -> RecurringTransaction {
    series_create::update(db, clock, id, change)
        .await
        .expect("series updates")
}

/// Reads a series back.
pub async fn reload(db: &Db, id: Uuid) -> RecurringTransaction {
    series_create::load(db, id)
        .await
        .expect("query runs")
        .expect("series exists")
}

/// Every occurrence of a series, by due date.
pub async fn occurrences(db: &Db, id: Uuid) -> Vec<RecurringOccurrence> {
    sqlx::query_as(
        "SELECT * FROM recurring_occurrences WHERE recurring_transaction_id = $1 ORDER BY due_on, id",
    )
    .bind(id)
    .fetch_all(db)
    .await
    .expect("occurrences load")
}

/// Sure's `recurring_occurrences.find_by!(due_on:)`.
pub async fn occurrence_on(db: &Db, id: Uuid, due: NaiveDate) -> RecurringOccurrence {
    occurrences(db, id)
        .await
        .into_iter()
        .find(|o| o.due_on == due)
        .expect("occurrence on that date")
}

/// Sure's `recurring_transactions.destroy_all` for one family.
pub async fn clear_family(db: &Db, family: Uuid) {
    let ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM recurring_transactions WHERE family_id = $1")
            .bind(family)
            .fetch_all(db)
            .await
            .expect("series ids");
    for id in ids {
        series_create::destroy(db, id)
            .await
            .expect("series destroys");
    }
}

/// A family row, as `Family.create!` writes it.
pub async fn new_family(db: &Db, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO families (id, created_at, updated_at, name, currency) VALUES ($1, $2, $2, $3, 'USD')",
    )
    .bind(id)
    .bind(now)
    .bind(name)
    .execute(db)
    .await
    .expect("family inserts");
    id
}

/// An account of a family. `accountable_type` is Sure's (`Depository`, `CreditCard`, `Loan`, ...).
pub async fn new_account(db: &Db, family: Uuid, name: &str, accountable_type: &str) -> Uuid {
    let id = Uuid::new_v4();
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO accounts (id, family_id, name, balance, currency, accountable_type, accountable_id, \
            status, created_at, updated_at) \
         VALUES ($1, $2, $3, 0, 'USD', $4, $5, 'active', $6, $6)",
    )
    .bind(id)
    .bind(family)
    .bind(name)
    .bind(accountable_type)
    .bind(Uuid::new_v4())
    .bind(now)
    .execute(db)
    .await
    .expect("account inserts");
    id
}

/// An account in a given currency, for multi-currency tests.
pub async fn new_account_in(db: &Db, family: Uuid, name: &str, currency: &str) -> Uuid {
    let id = new_account(db, family, name, "Depository").await;
    sqlx::query("UPDATE accounts SET currency = $2 WHERE id = $1")
        .bind(id)
        .bind(currency)
        .execute(db)
        .await
        .expect("currency sets");
    id
}

/// A family merchant (`Family.merchants.create!`).
pub async fn new_merchant(db: &Db, family: Uuid, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO merchants (id, created_at, updated_at, family_id, name, type) \
         VALUES ($1, $2, $2, $3, $4, 'FamilyMerchant')",
    )
    .bind(id)
    .bind(now)
    .bind(family)
    .bind(name)
    .execute(db)
    .await
    .expect("merchant inserts");
    id
}

/// A category of a family.
pub async fn new_category(db: &Db, family: Uuid, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO categories (id, created_at, updated_at, family_id, name) VALUES ($1, $2, $2, $3, $4)",
    )
    .bind(id)
    .bind(now)
    .bind(family)
    .bind(name)
    .execute(db)
    .await
    .expect("category inserts");
    id
}

/// One leg of a money movement: an entry and its transaction.
#[derive(Debug, Clone)]
pub struct Leg<'a> {
    pub account: Uuid,
    pub date: NaiveDate,
    pub amount: Decimal,
    pub currency: &'a str,
    pub name: &'a str,
    pub merchant: Option<Uuid>,
    pub category: Option<Uuid>,
    pub kind: &'a str,
    pub notes: Option<&'a str>,
}

impl<'a> Leg<'a> {
    /// `@account.entries.create!(date:, amount:, currency: "USD", name:, entryable: Transaction.new)`.
    pub fn new(account: Uuid, date: NaiveDate, amount: Decimal, name: &'a str) -> Self {
        Self {
            account,
            date,
            amount,
            currency: "USD",
            name,
            merchant: None,
            category: None,
            kind: "standard",
            notes: None,
        }
    }
}

/// The ids of an entry and the transaction it wraps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ids {
    pub entry: Uuid,
    pub transaction: Uuid,
}

/// Writes one entry with its transaction (`Transaction.create!` then `entries.create!`).
pub async fn add_entry(db: &Db, leg: &Leg<'_>) -> Ids {
    let transaction = Uuid::new_v4();
    let entry = Uuid::new_v4();
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO transactions (id, category_id, created_at, kind, merchant_id, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $3)",
    )
    .bind(transaction)
    .bind(leg.category)
    .bind(now)
    .bind(leg.kind)
    .bind(leg.merchant)
    .execute(db)
    .await
    .expect("transaction inserts");
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, created_at, currency, date, entryable_id, \
            entryable_type, name, notes, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'Transaction', $8, $9, $4)",
    )
    .bind(entry)
    .bind(leg.account)
    .bind(leg.amount)
    .bind(now)
    .bind(leg.currency)
    .bind(leg.date)
    .bind(transaction)
    .bind(leg.name)
    .bind(leg.notes)
    .execute(db)
    .await
    .expect("entry inserts");
    Ids { entry, transaction }
}

/// Writes a Transfer pair (`Transfer.create!(outflow_transaction:, inflow_transaction:)`) and returns
/// the transfer id. `status` is Sure's transfer status (`pending` or `confirmed`).
pub async fn add_transfer(db: &Db, outflow: &Leg<'_>, inflow: &Leg<'_>, status: &str) -> Uuid {
    let out = add_entry(db, outflow).await;
    let inc = add_entry(db, inflow).await;
    let id = Uuid::new_v4();
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO transfers (id, amount, created_at, inflow_transaction_id, notes, \
            outflow_transaction_id, status, updated_at) \
         VALUES ($1, $2, $3, $4, NULL, $5, $6, $3)",
    )
    .bind(id)
    .bind(outflow.amount.abs())
    .bind(now)
    .bind(inc.transaction)
    .bind(out.transaction)
    .bind(status)
    .execute(db)
    .await
    .expect("transfer inserts");
    id
}

/// `Transfer.create!` between two accounts with plain legs of `amount` on `date`, both kinds
/// `standard`, named "raw" as the Sure helper does.
pub async fn plain_transfer(
    db: &Db,
    from: Uuid,
    to: Uuid,
    date: NaiveDate,
    amount: Decimal,
) -> Uuid {
    let out = Leg::new(from, date, amount, "raw");
    let inc = Leg::new(to, date, -amount, "raw");
    add_transfer(db, &out, &inc, "pending").await
}

/// The ids of a transfer's two transactions and entries.
pub async fn transfer_legs(db: &Db, transfer: Uuid) -> (Ids, Ids) {
    let (out, inc): (Uuid, Uuid) = sqlx::query_as(
        "SELECT outflow_transaction_id, inflow_transaction_id FROM transfers WHERE id = $1",
    )
    .bind(transfer)
    .fetch_one(db)
    .await
    .expect("transfer exists");
    (entry_ids(db, out).await, entry_ids(db, inc).await)
}

async fn entry_ids(db: &Db, transaction: Uuid) -> Ids {
    let entry: Uuid = sqlx::query_scalar(
        "SELECT id FROM entries WHERE entryable_id = $1 AND entryable_type = 'Transaction'",
    )
    .bind(transaction)
    .fetch_one(db)
    .await
    .expect("entry of transaction");
    Ids { entry, transaction }
}

/// `transaction.update!(kind: ...)`.
pub async fn set_kind(db: &Db, transaction: Uuid, kind: &str) {
    sqlx::query("UPDATE transactions SET kind = $2 WHERE id = $1")
        .bind(transaction)
        .bind(kind)
        .execute(db)
        .await
        .expect("kind sets");
}

/// `entry.update!(notes: ...)`.
pub async fn set_notes(db: &Db, entry: Uuid, notes: &str) {
    sqlx::query("UPDATE entries SET notes = $2 WHERE id = $1")
        .bind(entry)
        .bind(notes)
        .execute(db)
        .await
        .expect("notes set");
}

/// `occurrence.allocations.create!(entry:, allocated_amount:, currency:, source:)`, confirmed.
pub async fn allocate(
    db: &Db,
    occurrence: &RecurringOccurrence,
    entry: Option<Uuid>,
    amount: Decimal,
    source: AllocationSource,
) {
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO recurring_allocations \
           (id, allocated_amount, created_at, currency, entry_id, recurring_occurrence_id, source, \
            state, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'confirmed', $3)",
    )
    .bind(Uuid::new_v4())
    .bind(amount)
    .bind(now)
    .bind(&occurrence.currency)
    .bind(entry)
    .bind(occurrence.id)
    .bind(source)
    .execute(db)
    .await
    .expect("allocation inserts");
}

/// `series.recurring_price_changes.create!(...)`.
pub async fn price_change(
    db: &Db,
    series: &RecurringTransaction,
    effective_on: NaiveDate,
    previous: Decimal,
    new: Decimal,
    source: PriceChangeSource,
) {
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO recurring_price_changes \
           (id, created_at, currency, effective_on, entry_id, new_amount, previous_amount, \
            recurring_transaction_id, source, updated_at) \
         VALUES ($1, $2, $3, $4, NULL, $5, $6, $7, $8, $2)",
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(&series.currency)
    .bind(effective_on)
    .bind(new)
    .bind(previous)
    .bind(series.id)
    .bind(source)
    .execute(db)
    .await
    .expect("price change inserts");
}

/// `RecurringMatchRejection.create!(recurring_transaction:, entry:)`.
pub async fn reject(db: &Db, series: Uuid, entry: Uuid) {
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO recurring_match_rejections (id, created_at, entry_id, recurring_transaction_id, updated_at) \
         VALUES ($1, $2, $3, $4, $2)",
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(entry)
    .bind(series)
    .execute(db)
    .await
    .expect("rejection inserts");
}

/// `series.update!(bank_reference: ...)`-style test helper for a plain struct.
pub fn is_active(row: &RecurringTransaction) -> bool {
    row.status == RecurringStatus::Active
}
