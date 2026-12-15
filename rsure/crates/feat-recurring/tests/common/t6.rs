//! Test helpers for the matcher port (Sure's `test/models/recurring_transaction/matcher_test.rb`).
//! Series and occurrences come from the t4 helpers (the create callback and its generator), entries
//! from t5. The bits the matcher reads that those helpers do not write (merchant, extra, notes,
//! transfer legs, rejections, raw allocations) are written here with SQL.
#![allow(dead_code)]

use chrono::NaiveDate;
use feat_recurring::engine::allocator::{AllocateInput, Allocator, MatchInput};
use feat_recurring::engine::matcher::Matcher;
use feat_recurring::engine::occurrence::{self, DerivedState};
use feat_recurring::engine::occurrence_generator::{Clock, OccurrenceGenerator};
use kernel::db::Db;
use kernel::models::{BillType, Entry, RecurringOccurrence, RecurringTransaction};
use kernel::test_support::TestDb;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::common::{dylan_family, fixture_db, label, today};
use crate::t4;
use crate::t5;

/// Sure's `setup`: the fixtures, with the family's series destroyed first.
pub async fn start() -> TestDb {
    let db = fixture_db().await;
    let pool: &Db = &db;
    sqlx::query("DELETE FROM recurring_transactions WHERE family_id = $1")
        .bind(dylan_family())
        .execute(pool)
        .await
        .expect("family series destroyed");
    db
}

pub fn clock() -> Clock {
    t5::clock()
}

/// The family's `depository` account, Sure's `@account`.
pub fn account() -> Uuid {
    label("depository")
}

/// The fixture merchant `netflix`.
pub fn netflix() -> Uuid {
    label("netflix")
}

/// The fixture merchant `amazon`.
pub fn amazon() -> Uuid {
    label("amazon")
}

/// `create_series`' options. `day_offset` is the due date relative to today.
pub struct Bill<'a> {
    pub name: &'a str,
    pub merchant: Option<Uuid>,
    pub amount: Decimal,
    pub day_offset: i64,
    pub dedup: &'a str,
    pub account: Option<Uuid>,
    pub hints: Value,
    pub destination: Option<Uuid>,
    pub income: bool,
    pub transfer: bool,
}

impl<'a> Bill<'a> {
    /// A monthly bill of `name` for `amount`, due `day_offset` days from today.
    pub fn new(name: &'a str, amount: Decimal, day_offset: i64) -> Self {
        Self {
            name,
            merchant: None,
            amount,
            day_offset,
            dedup: "",
            account: Some(account()),
            hints: json!({}),
            destination: None,
            income: false,
            transfer: false,
        }
    }

    /// A recurring transfer (`bill_type: transfer`).
    pub fn transfer(mut self) -> Self {
        self.transfer = true;
        self
    }

    pub fn merchant(mut self, merchant: Uuid) -> Self {
        self.merchant = Some(merchant);
        self
    }

    pub fn dedup(mut self, dedup: &'a str) -> Self {
        self.dedup = dedup;
        self
    }

    pub fn hints(mut self, hints: Value) -> Self {
        self.hints = hints;
        self
    }

    pub fn destination(mut self, account: Uuid) -> Self {
        self.destination = Some(account);
        self
    }

    pub fn income(mut self) -> Self {
        self.income = true;
        self
    }

    pub fn unscoped(mut self) -> Self {
        self.account = None;
        self
    }
}

/// Sure's `create_series`: creates the series and generates its occurrences.
pub async fn bill(db: &Db, spec: Bill<'_>) -> RecurringTransaction {
    let due = today() + chrono::Duration::days(spec.day_offset);
    let mut row = t4::new_row(
        dylan_family(),
        spec.account,
        spec.name,
        spec.amount,
        "USD",
        due,
        t5::now(),
    );
    // Sure's `create_series(name: nil, merchant:)`: a merchant bill carries no name.
    if spec.name.is_empty() {
        row.name = None;
    }
    row.merchant_id = spec.merchant;
    row.dedup_scope = spec.dedup.to_string();
    row.matcher_hints = spec.hints;
    row.destination_account_id = spec.destination;
    if spec.income {
        row.bill_type = BillType::Income;
    }
    if spec.transfer {
        row.bill_type = BillType::Transfer;
    }
    t4::create(db, clock(), &row, &[]).await;
    t4::load(db, row.id).await
}

/// `series.occurrences.order(:due_on).first`.
pub async fn first_occurrence(db: &Db, series_id: Uuid) -> RecurringOccurrence {
    let mut occurrences = t4::occurrences(db, series_id).await;
    occurrences.sort_by_key(|occ| occ.due_on);
    occurrences
        .into_iter()
        .next()
        .expect("series has an occurrence")
}

/// `create_entry`' options. Defaults: the depository account, a standard transaction, no merchant.
pub struct Charge<'a> {
    pub amount: Decimal,
    pub date: NaiveDate,
    pub name: &'a str,
    pub merchant: Option<Uuid>,
    pub extra: Option<Value>,
    pub notes: Option<&'a str>,
    pub account: Uuid,
}

impl<'a> Charge<'a> {
    pub fn new(amount: Decimal, date: NaiveDate, name: &'a str) -> Self {
        Self {
            amount,
            date,
            name,
            merchant: None,
            extra: None,
            notes: None,
            account: account(),
        }
    }

    pub fn merchant(mut self, merchant: Uuid) -> Self {
        self.merchant = Some(merchant);
        self
    }

    pub fn extra(mut self, extra: Value) -> Self {
        self.extra = Some(extra);
        self
    }

    pub fn notes(mut self, notes: &'a str) -> Self {
        self.notes = Some(notes);
        self
    }

    pub fn account(mut self, account: Uuid) -> Self {
        self.account = account;
        self
    }
}

/// Sure's `create_entry`.
pub async fn charge(db: &Db, spec: Charge<'_>) -> Entry {
    let inserted =
        t5::insert_entry(db, spec.account, spec.date, spec.amount, "USD", spec.name).await;
    let pool: &Db = db;
    sqlx::query("UPDATE transactions SET merchant_id = $2, extra = $3 WHERE id = $1")
        .bind(inserted.entryable_id)
        .bind(spec.merchant)
        .bind(spec.extra.unwrap_or_else(|| json!({})))
        .execute(pool)
        .await
        .expect("transaction updated");
    if let Some(notes) = spec.notes {
        sqlx::query("UPDATE entries SET notes = $2 WHERE id = $1")
            .bind(inserted.id)
            .bind(notes)
            .execute(pool)
            .await
            .expect("notes set");
    }
    t5::entry(db, inserted.id).await
}

/// Sure's `split!`: the parent is excluded and each child copies the parent's merchant unless the
/// part names its own (t5's split copies only the account, date and currency).
pub async fn split(db: &Db, parent: &Entry, parts: &[t5::Part<'_>]) -> Vec<Entry> {
    let children = t5::split(db, parent, parts).await;
    let parent_tx = t5::transaction_of(db, parent).await;
    let child_transactions: Vec<Uuid> = children.iter().filter_map(|c| c.entryable_id).collect();
    let pool: &Db = db;
    sqlx::query(
        "UPDATE transactions SET merchant_id = $2 WHERE id = ANY($1) AND merchant_id IS NULL",
    )
    .bind(child_transactions)
    .bind(parent_tx.merchant_id)
    .execute(pool)
    .await
    .expect("children take the parent's merchant");
    children
}

/// Sure's `create_transfer`: the outflow (a loan payment on `from`) and its inflow (a funds movement
/// on `to`, same amount, opposite sign). Returns the outflow.
pub async fn transfer(
    db: &Db,
    amount: Decimal,
    date: NaiveDate,
    to: Uuid,
    name: &str,
    notes: Option<&str>,
    inflow_notes: Option<&str>,
) -> Entry {
    let outflow = charge(
        db,
        Charge {
            amount,
            date,
            name,
            merchant: None,
            extra: None,
            notes,
            account: account(),
        },
    )
    .await;
    t5::set_transaction_kind(db, &outflow, "loan_payment").await;

    let inflow = charge(
        db,
        Charge {
            amount: -amount,
            date,
            name,
            merchant: None,
            extra: None,
            notes: inflow_notes,
            account: to,
        },
    )
    .await;
    t5::set_transaction_kind(db, &inflow, "funds_movement").await;

    let pool: &Db = db;
    sqlx::query(
        "INSERT INTO transfers (amount, inflow_transaction_id, outflow_transaction_id, status, created_at, updated_at) \
         VALUES ($1, $2, $3, 'confirmed', $4, $4)",
    )
    .bind(amount)
    .bind(inflow.entryable_id)
    .bind(outflow.entryable_id)
    .bind(t5::now())
    .execute(pool)
    .await
    .expect("transfer inserted");
    outflow
}

/// Sure's `RecurringMatchRejection.create!`.
pub async fn reject(db: &Db, series_id: Uuid, entry_id: Uuid) {
    let pool: &Db = db;
    sqlx::query(
        "INSERT INTO recurring_match_rejections (recurring_transaction_id, entry_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $3)",
    )
    .bind(series_id)
    .bind(entry_id)
    .bind(t5::now())
    .execute(pool)
    .await
    .expect("rejection inserted");
}

/// Sure's `allocations.create!` on an entry with no `match_confidence` and no source amount: a raw
/// allocation with its state, source and signals.
pub async fn link(
    db: &Db,
    occurrence_id: Uuid,
    entry: &Entry,
    amount: Decimal,
    state: &str,
    source: &str,
    signals: Value,
) -> Uuid {
    link_with(
        db,
        occurrence_id,
        entry,
        amount,
        state,
        source,
        signals,
        None,
        false,
    )
    .await
}

/// Sure's `allocations.create!` with an explicit `match_confidence` and, when `with_source`, the
/// `source_amount` and `source_currency` of the amount in USD.
#[allow(clippy::too_many_arguments)]
pub async fn link_with(
    db: &Db,
    occurrence_id: Uuid,
    entry: &Entry,
    amount: Decimal,
    state: &str,
    source: &str,
    signals: Value,
    confidence: Option<Decimal>,
    with_source: bool,
) -> Uuid {
    let pool: &Db = db;
    sqlx::query_scalar(
        "INSERT INTO recurring_allocations (recurring_occurrence_id, entry_id, allocated_amount, currency, \
         source_amount, source_currency, state, source, paid_on, match_confidence, match_signals, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', $9, $10, $4, $5, $6, $11, $7, $8, $8) RETURNING id",
    )
    .bind(occurrence_id)
    .bind(entry.id)
    .bind(amount)
    .bind(state)
    .bind(source)
    .bind(entry.date)
    .bind(signals)
    .bind(t5::now())
    .bind(with_source.then_some(amount))
    .bind(with_source.then_some("USD"))
    .bind(confidence)
    .fetch_one(pool)
    .await
    .expect("allocation linked")
}

/// Sure's `update!(excluded: true)` on an entry.
pub async fn exclude(db: &Db, entry_id: Uuid) {
    let pool: &Db = db;
    sqlx::query("UPDATE entries SET excluded = TRUE WHERE id = $1")
        .bind(entry_id)
        .execute(pool)
        .await
        .expect("entry excluded");
}

/// Sure's `Matcher.new(family).repair_orphans!`.
pub async fn repair(db: &Db) -> u64 {
    Matcher::new(db, dylan_family(), clock())
        .repair_orphans()
        .await
        .expect("orphan repair")
}

/// `series.recurring_occurrences.order(:due_on)`.
pub async fn occurrences_sorted(db: &Db, series_id: Uuid) -> Vec<RecurringOccurrence> {
    let mut occurrences = t4::occurrences(db, series_id).await;
    occurrences.sort_by_key(|occ| occ.due_on);
    occurrences
}

/// Sure's `OccurrenceGenerator.new(series).backfill!(from:)`, through today.
pub async fn backfill_occurrences(db: &Db, series: &RecurringTransaction, from: NaiveDate) {
    let rules = t4::load_rules(db, series.id).await;
    let generator = OccurrenceGenerator::new(series, &rules).expect("generator");
    let mut conn = db.acquire().await.expect("connection");
    generator
        .backfill(&mut conn, clock(), from, today())
        .await
        .expect("backfilled");
}

/// Sure's `OccurrenceGenerator.new(series).generate!`.
pub async fn generate_occurrences(db: &Db, series: &RecurringTransaction) {
    let rules = t4::load_rules(db, series.id).await;
    let generator = OccurrenceGenerator::new(series, &rules).expect("generator");
    let mut conn = db.acquire().await.expect("connection");
    generator
        .generate(&mut conn, clock(), None)
        .await
        .expect("generated");
}

/// A weekly bill due today (`create_series(preset: "weekly")`).
pub async fn weekly_series(db: &Db, name: &str, amount: Decimal) -> RecurringTransaction {
    let spec = t4::Spec {
        preset: "weekly",
        ..t4::Spec::monthly(name, amount, today())
    };
    t4::create_series(db, clock(), dylan_family(), spec).await
}

/// `occurrence.overdue?`: the series is active and the derived state is overdue on today's date.
pub fn overdue(occ: &RecurringOccurrence, series: &RecurringTransaction) -> bool {
    series.status == kernel::models::RecurringStatus::Active
        && matches!(
            occurrence::derived_state(
                occ.status,
                occ.due_on,
                occ.snoozed_until,
                series.notify_days_before,
                series.overdue_grace_days,
                today(),
            ),
            DerivedState::Overdue
        )
}

/// Sure's `Matcher.new(family).explain(occurrence, entry)`.
pub async fn explain(
    db: &Db,
    occurrence_id: Uuid,
    entry_id: Uuid,
) -> Option<feat_recurring::engine::matcher::Explanation> {
    Matcher::new(db, dylan_family(), clock())
        .explain(occurrence_id, entry_id)
        .await
        .expect("explain")
}

/// Sure's `Allocator.new(occurrence).allocate!(entry:)`: a manual payment from an entry.
pub async fn manual_allocate(db: &Db, occurrence_id: Uuid, entry: &Entry) {
    Allocator::new(dylan_family(), occurrence_id, clock())
        .allocate(
            db,
            AllocateInput {
                entry_id: Some(entry.id),
                amount: None,
                paid_on: None,
                source: None,
                cap_at_remaining: false,
                categorize: false,
            },
        )
        .await
        .expect("manual payment allocated");
}

/// Sure's `Allocator.new(occurrence).allocate_matched!(entry:, state:, confidence: 1, signals:)`.
/// Unlike [`link`] it refreshes the cycle's close state, as the allocator does.
pub async fn allocate_matched(
    db: &Db,
    occurrence_id: Uuid,
    entry: &Entry,
    state: kernel::models::AllocationState,
    signals: Value,
) -> kernel::models::RecurringAllocation {
    Allocator::new(dylan_family(), occurrence_id, clock())
        .allocate_matched(
            db,
            MatchInput {
                entry_id: entry.id,
                state,
                confidence: "1".parse().expect("decimal"),
                signals,
            },
        )
        .await
        .expect("matched allocation written")
        .expect("allocation returned")
}

/// Sure's `occurrence.close!(status, source:)`.
pub async fn close_cycle(
    db: &Db,
    occurrence_id: Uuid,
    status: kernel::models::OccurrenceStatus,
    source: &str,
) {
    occurrence::close(db, dylan_family(), occurrence_id, status, source, clock())
        .await
        .expect("occurrence closed");
}

/// Sure's `series.recurring_occurrences.destroy_all`.
pub async fn destroy_occurrences(db: &Db, series_id: Uuid) {
    let pool: &Db = db;
    sqlx::query("DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1")
        .bind(series_id)
        .execute(pool)
        .await
        .expect("occurrences destroyed");
}

/// One allocation by id.
pub async fn allocation(db: &Db, id: Uuid) -> kernel::models::RecurringAllocation {
    let pool: &Db = db;
    sqlx::query_as("SELECT * FROM recurring_allocations WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("allocation exists")
}

/// Sure's `occurrence.reopen!`.
pub async fn reopen(db: &Db, occurrence_id: Uuid) {
    occurrence::reopen(db, dylan_family(), occurrence_id, clock())
        .await
        .expect("occurrence reopened");
}

/// Sure's `Matcher.new(family).run!`.
pub async fn run(db: &Db) -> u64 {
    Matcher::new(db, dylan_family(), clock())
        .run()
        .await
        .expect("matcher run")
}

/// Sure's `Matcher.new(family).run_backfill!`.
pub async fn backfill(db: &Db) -> u64 {
    Matcher::new(db, dylan_family(), clock())
        .run_backfill()
        .await
        .expect("matcher backfill")
}

/// All allocations of an occurrence, for assertions.
pub async fn allocations(db: &Db, occurrence_id: Uuid) -> Vec<kernel::models::RecurringAllocation> {
    t5::allocations_of(db, occurrence_id).await
}

/// The amount of an occurrence's expected payment, as the series row states it.
pub async fn series_amount(db: &Db, id: Uuid) -> Decimal {
    t5::series_row(db, id).await.amount
}
