//! Port of Sure's `RecurringTransaction::Matcher` (app/models/recurring_transaction/matcher.rb).
//!
//! Scores candidate entries against a family's open occurrences and writes allocations through the
//! [`Allocator`]: confirmed at the exact tier, suggested at the high tier, nothing below. Every signal
//! behind a score is stored on the allocation so the user can see why something matched.
//!
//! Conservative by design: auto-linking needs both a high score and an unambiguous winner, user
//! rejections are sticky, and a pending entry is never auto-linked. "Today" comes from the [`Clock`]
//! the caller passes; nothing here reads the system clock or uses `NOW()` in SQL.
//!
//! Sure keeps per-instance memos. Here every run starts from empty memos, so a run always sees the
//! transfers, occurrences and rejections as they are in the database.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::NaiveDate;
use kernel::db::{self, Db, lock_namespace};
use kernel::models::{
    AllocationState, BillType, Entry, OccurrenceStatus, RecurrenceRule as Row, RecurringAllocation,
    RecurringOccurrence, RecurringStatus, RecurringTransaction,
};
use kernel::money;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

use super::allocator::{Allocator, AllocatorError, MatchInput, entry_lock_id};
use super::occurrence::{self, CLOSE_EPSILON, DerivedState};
use super::occurrence_generator::Clock;
use super::schedule::{Schedule, ScheduleError};
use super::series;

/// The select every entry query starts from (the entry, its transaction's kind, merchant and extra),
/// followed by the caller's literal tail. A literal, so sqlx sees a static query string.
macro_rules! candidate_entry_sql {
    ($tail:literal) => {
        concat!(
            "SELECT e.*, t.kind::text AS tx_kind, t.merchant_id AS tx_merchant_id, t.extra AS tx_extra, m.name AS tx_merchant_name \
             FROM entries e \
             JOIN accounts a ON a.id = e.account_id \
             JOIN transactions t ON t.id = e.entryable_id \
             LEFT JOIN merchants m ON m.id = t.merchant_id",
            " ",
            $tail
        )
    };
}

/// Tier thresholds over a maximum score of about 1.0.
pub const EXACT_TIER: Decimal = Decimal::from_parts(85, 0, 0, false, 2);
pub const HIGH_TIER: Decimal = Decimal::from_parts(60, 0, 0, false, 2);

/// An exact-tier match only auto-links when it beats the entry's next-best occurrence by this margin.
pub const AMBIGUITY_MARGIN: Decimal = Decimal::from_parts(15, 0, 0, false, 2);

/// Learned tolerance never widens beyond this, whatever the user confirms.
pub const MAX_LEARNED_TOLERANCE_PCT: i64 = 25;

/// Added to the score of a payment whose note carries the series' bank reference.
pub const REFERENCE_BONUS: Decimal = Decimal::from_parts(25, 0, 0, false, 2);

/// A live run only looks at reference payments of the last this many days.
pub const REFERENCE_LOOKBACK_DAYS: i64 = 90;

/// Settled cycles up to one cadence older than the lookback stay candidates, so the nearest cycle is
/// loaded.
pub const MAX_CYCLE_DAYS: i64 = 366;

/// Shorter references are too likely to appear in unrelated notes by chance.
pub const MIN_REFERENCE_LENGTH: usize = 3;

/// `Transaction::TRANSFER_KINDS`.
const TRANSFER_KINDS: [&str; 4] = [
    "funds_movement",
    "cc_payment",
    "loan_payment",
    "investment_contribution",
];

/// `Transaction::PENDING_PROVIDERS`.
const PENDING_PROVIDERS: [&str; 10] = [
    "akahu",
    "enable_banking",
    "financekit",
    "lunchflow",
    "mercury",
    "monobank",
    "plaid",
    "redbark",
    "simplefin",
    "up",
];

/// Failures of a matcher run. A database or allocator failure stops the run; the candidates the
/// allocator refuses for being over-allocated are skipped instead, as in Sure.
#[derive(Debug, thiserror::Error)]
pub enum MatcherError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Allocator(#[from] AllocatorError),
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
    /// The occurrence or entry does not belong to the family.
    #[error("the occurrence or entry is not in this family")]
    NotFound,
}

/// The score breakdown of one entry against one occurrence: the numeric signals and the reference
/// the note carried. Stored on the allocation as `match_signals`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Signals {
    scores: BTreeMap<&'static str, Decimal>,
    reference: Option<String>,
}

impl Signals {
    /// The numeric signal under `key` (`merchant`, `name`, `transfer`, `amount`, `date`, `account`).
    pub fn score(&self, key: &str) -> Option<Decimal> {
        self.scores.get(key).copied()
    }

    /// The series' bank reference, when the entry's note carried it. The note itself is never kept.
    pub fn reference(&self) -> Option<&str> {
        self.reference.as_deref()
    }

    /// Whether a signal of this name is present (`reference` included).
    pub fn contains(&self, key: &str) -> bool {
        self.scores.contains_key(key) || (key == "reference" && self.reference.is_some())
    }

    fn set(&mut self, key: &'static str, value: Decimal) {
        self.scores.insert(key, value);
    }

    fn total(&self) -> Decimal {
        self.scores.values().copied().sum()
    }

    /// `values_at(:amount, :date, :account).compact.sum`: the part of a score that depends on the
    /// payment's fit, used to break ties between two bills that share a reference.
    fn reference_fit(&self) -> Decimal {
        ["amount", "date", "account"]
            .iter()
            .filter_map(|key| self.score(key))
            .sum()
    }

    /// The JSON `match_signals` column holds.
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        for (key, value) in &self.scores {
            map.insert(
                (*key).to_string(),
                json!(value.to_f64().unwrap_or_default()),
            );
        }
        if let Some(reference) = &self.reference {
            map.insert("reference".to_string(), json!(reference));
        }
        Value::Object(map)
    }
}

/// `RecurringTransaction::Matcher::Explanation`: why an entry matches an occurrence.
#[derive(Debug, Clone, PartialEq)]
pub struct Explanation {
    pub confidence: Decimal,
    pub signals: Signals,
}

/// Which tier a candidate lands in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier {
    Exact,
    High,
}

/// `Matcher.normalize_name`: downcased, whitespace runs collapsed to one space, trimmed.
pub fn normalize_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// `Matcher.with_note_patterns`' LIKE pattern for one needle: `%` and `_` escaped, every run of
/// whitespace a wildcard.
pub fn like_pattern(needle: &str) -> String {
    let escaped = needle
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!(
        "%{}%",
        escaped.split_whitespace().collect::<Vec<_>>().join("%")
    )
}

/// `Matcher.with_note_patterns(scope, patterns)` for a query over `entries e` joined to
/// `transactions t`: narrows it to entries whose note matches one of the LIKE `patterns`, or that
/// are the outflow of a transfer whose inflow note matches. Appends an `AND (...)` predicate.
pub fn with_note_patterns(query: &mut QueryBuilder<Postgres>, patterns: &[String]) {
    query
        .push(" AND (e.notes ILIKE ANY(")
        .push_bind(patterns.to_vec())
        .push(") OR t.id IN (SELECT tr.outflow_transaction_id FROM transfers tr JOIN entries ie ON ie.entryable_id = tr.inflow_transaction_id AND ie.entryable_type = 'Transaction' WHERE ie.notes ILIKE ANY(")
        .push_bind(patterns.to_vec())
        .push(")))");
}

/// A series as the matcher reads it: its row and its cycle length in days.
#[derive(Debug, Clone)]
struct SeriesInfo {
    row: RecurringTransaction,
    /// `(365.25 / occurrences_per_year).floor`.
    cycle_days: i64,
}

/// `(365.25 / occurrences_per_year).floor`. A series with no cadence falls back to a year.
fn cycle_length(occurrences_per_year: f64) -> i64 {
    if occurrences_per_year > 0.0 {
        ((365.25 / occurrences_per_year).floor() as i64).max(1)
    } else {
        365
    }
}

/// An occurrence with the series it belongs to.
#[derive(Debug, Clone)]
struct Occ {
    row: RecurringOccurrence,
    series: SeriesInfo,
}

impl Occ {
    fn id(&self) -> Uuid {
        self.row.id
    }

    fn series_id(&self) -> Uuid {
        self.row.recurring_transaction_id
    }

    fn scheduled(&self) -> bool {
        self.row.status == OccurrenceStatus::Scheduled
    }

    fn paid(&self) -> bool {
        self.row.status == OccurrenceStatus::Paid
    }

    /// `effective_due_on`: a snooze postpones the presented due date.
    fn effective_due(&self) -> NaiveDate {
        occurrence::effective_due_on(self.row.due_on, self.row.snoozed_until)
    }
}

/// An entry as the matcher reads it: the row and the transaction facts it checks.
#[derive(Debug, Clone)]
struct EntryView {
    row: Entry,
    date: NaiveDate,
    /// `entry.entryable.transfer?`.
    transfer: bool,
    /// `entry.entryable.merchant_id`.
    merchant_id: Option<Uuid>,
    /// `entry.entryable.merchant&.name`.
    merchant_name: Option<String>,
    /// `entry.entryable.pending?`.
    pending: bool,
}

impl EntryView {
    fn from_row(row: EntryRow) -> Option<Self> {
        let date = row.entry.date?;
        Some(Self {
            transfer: TRANSFER_KINDS.contains(&row.tx_kind.as_str()),
            merchant_id: row.tx_merchant_id,
            merchant_name: row.tx_merchant_name,
            pending: pending_extra(&row.tx_extra),
            date,
            row: row.entry,
        })
    }

    fn transaction_id(&self) -> Option<Uuid> {
        self.row.entryable_id
    }
}

/// An entry joined to its transaction's kind, merchant and extra, as the matcher loads it.
#[derive(Debug, sqlx::FromRow)]
struct EntryRow {
    #[sqlx(flatten)]
    entry: Entry,
    tx_kind: String,
    tx_merchant_id: Option<Uuid>,
    tx_extra: Value,
    tx_merchant_name: Option<String>,
}

/// `named_on?`: the entry's bank text is a name the series knows, or its merchant carries one of
/// the series' own names.
fn named_on(row: &RecurringTransaction, entry: &EntryView) -> bool {
    series::named_on(
        &entry.row.name,
        entry.merchant_name.as_deref(),
        &series::known_names(row),
        &series::own_names(row),
    )
}

/// `Transaction.pending_extra?`: a provider's pending flag, read as ActiveModel reads booleans.
fn pending_extra(extra: &Value) -> bool {
    PENDING_PROVIDERS.iter().any(|provider| {
        extra
            .get(provider)
            .and_then(Value::as_object)
            .and_then(|data| data.get("pending"))
            .is_some_and(truthy)
    })
}

/// ActiveModel's boolean cast for a stored flag: the usual false spellings are false, every other
/// present value is true.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !matches!(
            text.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "f" | "false" | "off" | "no" | "n"
        ),
        Value::Null | Value::Array(_) | Value::Object(_) => false,
    }
}

/// A window of dates an occurrence can be matched to, both ends inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Window {
    start: NaiveDate,
    end: NaiveDate,
}

impl Window {
    fn contains(&self, date: NaiveDate) -> bool {
        self.start <= date && date <= self.end
    }

    fn span(&self) -> i64 {
        (self.end - self.start).num_days()
    }
}

/// A scored pairing of an entry with an occurrence that clears the high tier.
#[derive(Debug, Clone)]
struct Candidate {
    occ: Occ,
    entry: EntryView,
    confidence: Decimal,
    signals: Signals,
}

impl Candidate {
    fn reference_matched(&self) -> bool {
        self.signals.reference().is_some()
    }
}

/// A row of `recurring_allocations` on a family's occurrence, for the reconciliation pass.
struct Reconcilable {
    allocation: RecurringAllocation,
    occ: Occ,
    entry: EntryView,
}

/// Scores candidate entries against a family's open occurrences and writes allocations.
pub struct Matcher<'a> {
    db: &'a Db,
    family_id: Uuid,
    clock: Clock,
    series: HashMap<Uuid, SeriesInfo>,
    /// `account_id => [(series id, normalized reference)]` over active, non-income series.
    references: HashMap<Uuid, Vec<(Uuid, String)>>,
    /// Outflow transaction id => the account its transfer pays into.
    transfer_destinations: HashMap<Uuid, Option<Uuid>>,
    /// Outflow transaction id => the note on the receiving side of its transfer.
    transfer_inflow_notes: HashMap<Uuid, Option<String>>,
    /// Set once the transfers of the window were preloaded: a missing key then means no transfer.
    transfer_destinations_complete: bool,
    expected: HashMap<Uuid, Decimal>,
    reconcile_checks: Vec<Uuid>,
}

impl<'a> Matcher<'a> {
    /// `Matcher.new(family)`. `clock.today` is the family's today.
    pub fn new(db: &'a Db, family_id: Uuid, clock: Clock) -> Self {
        Self {
            db,
            family_id,
            clock,
            series: HashMap::new(),
            references: HashMap::new(),
            transfer_destinations: HashMap::new(),
            transfer_inflow_notes: HashMap::new(),
            transfer_destinations_complete: false,
            expected: HashMap::new(),
            reconcile_checks: Vec::new(),
        }
    }

    /// `run!`: live mode. Exact-tier matches are confirmed, high-tier ones become suggestions.
    /// Returns the number of allocations written.
    pub async fn run(&mut self) -> Result<u64, MatcherError> {
        self.start_run().await?;
        self.reconcile_reference_allocations().await?;
        let candidates = self.collect_candidates(false).await?;
        let written = self.apply(candidates, true).await?;
        self.close_reference_settled().await?;
        Ok(written)
    }

    /// `run_backfill!`: only unambiguous exact-tier matches are written, as confirmed history.
    /// Settled cycles of the whole history stay candidates.
    pub async fn run_backfill(&mut self) -> Result<u64, MatcherError> {
        self.start_run().await?;
        self.reconcile_reference_allocations().await?;
        let candidates = self.collect_candidates(true).await?;
        let written = self.apply(candidates, false).await?;
        self.close_reference_settled().await?;
        Ok(written)
    }

    /// `repair_orphans!`: re-attaches allocations whose entry was replaced under them (a provider
    /// reposts a pending transaction as a new row). Returns how many were re-attached.
    pub async fn repair_orphans(&mut self) -> Result<u64, MatcherError> {
        self.start_run().await?;
        let orphans: Vec<RecurringAllocation> = sqlx::query_as(
            "SELECT a.* FROM recurring_allocations a \
             JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
             WHERE o.family_id = $1 AND a.entry_id IS NULL \
               AND a.source IN ('auto_matched', 'user_confirmed') \
             ORDER BY a.id",
        )
        .bind(self.family_id)
        .fetch_all(self.db)
        .await?;

        let mut repaired = 0;
        for allocation in orphans {
            let Some(occ) = self
                .occurrence_of(allocation.recurring_occurrence_id)
                .await?
            else {
                continue;
            };
            let series = occ.series.row.clone();

            // Allocations store magnitudes, entries store signs: both signs are looked up.
            let mut amounts: Vec<Decimal> = Vec::new();
            for amount in [allocation.source_amount, Some(allocation.allocated_amount)]
                .into_iter()
                .flatten()
            {
                for signed in [amount, -amount] {
                    if !amounts.contains(&signed) {
                        amounts.push(signed);
                    }
                }
            }
            let currency = allocation
                .source_currency
                .clone()
                .unwrap_or_else(|| allocation.currency.clone());

            let rows: Vec<EntryRow> = sqlx::query_as(candidate_entry_sql!(
                "\
                 WHERE a.family_id = $1 AND e.entryable_type = 'Transaction' \
                   AND e.currency = $2 AND e.date IS NOT DISTINCT FROM $3 \
                   AND e.amount = ANY($4) \
                   AND e.id NOT IN (SELECT entry_id FROM recurring_allocations WHERE entry_id IS NOT NULL) \
                   AND ($5::uuid IS NULL OR e.account_id = $5) \
                   AND e.id NOT IN (SELECT entry_id FROM recurring_match_rejections \
                                     WHERE recurring_transaction_id = $6) \
                 ORDER BY e.id"
            ))
            .bind(self.family_id)
            .bind(&currency)
            .bind(allocation.paid_on)
            .bind(&amounts)
            .bind(series.account_id)
            .bind(series.id)
            .fetch_all(self.db)
            .await?;

            let mut replacement = None;
            for row in rows {
                let Some(entry) = EntryView::from_row(row) else {
                    continue;
                };
                if self.repair_identity(&series, &entry).await? {
                    replacement = Some(entry);
                    break;
                }
            }
            let Some(replacement) = replacement else {
                continue;
            };

            sqlx::query(
                "UPDATE recurring_allocations SET entry_id = $2, updated_at = $3 WHERE id = $1",
            )
            .bind(allocation.id)
            .bind(replacement.row.id)
            .bind(self.clock.now)
            .execute(self.db)
            .await?;
            Allocator::new(self.family_id, occ.id(), self.clock)
                .categorize_reattached(self.db, allocation.id)
                .await?;
            repaired += 1;
        }
        Ok(repaired)
    }

    /// `explain`: scores one entry against one occurrence of the family for a surface that shows a
    /// person why something matches. `None` means the entry could never belong to this series. Read
    /// only.
    pub async fn explain(
        &mut self,
        occurrence_id: Uuid,
        entry_id: Uuid,
    ) -> Result<Option<Explanation>, MatcherError> {
        self.start_run().await?;
        let occ = self
            .occurrence_of(occurrence_id)
            .await?
            .ok_or(MatcherError::NotFound)?;
        let entry = self
            .entry_of(entry_id)
            .await?
            .ok_or(MatcherError::NotFound)?;

        if !self.identity_matches(&occ.series.row, &entry).await? {
            return Ok(None);
        }
        let reference = self.matched_reference(&occ.series.row, &entry).await?;
        if !self.within_window(&occ, &entry) && reference.is_none() {
            return Ok(None);
        }
        let (confidence, signals) = self.score(&occ, &entry).await?;
        if confidence <= Decimal::ZERO {
            return Ok(None);
        }
        Ok(Some(Explanation {
            confidence: confidence.min(Decimal::ONE),
            signals,
        }))
    }

    /// The entries the last reconciliation pass judged, in the order it judged them. Each is an entry
    /// of a confirmed auto allocation that reconciliation looked at, so tests can check which
    /// allocations are loaded for it.
    pub fn reconcile_checks(&self) -> &[Uuid] {
        &self.reconcile_checks
    }

    /// Empties the per-run memos and loads the family's series, with their cadence and references.
    async fn start_run(&mut self) -> Result<(), MatcherError> {
        self.transfer_destinations.clear();
        self.transfer_inflow_notes.clear();
        self.transfer_destinations_complete = false;
        self.expected.clear();
        self.reconcile_checks.clear();

        let rows: Vec<RecurringTransaction> =
            sqlx::query_as("SELECT * FROM recurring_transactions WHERE family_id = $1 ORDER BY id")
                .bind(self.family_id)
                .fetch_all(self.db)
                .await?;
        let rules: Vec<Row> = sqlx::query_as(
            "SELECT rr.* FROM recurrence_rules rr \
             JOIN recurring_transactions rt ON rt.id = rr.recurring_transaction_id \
             WHERE rt.family_id = $1 ORDER BY rr.recurring_transaction_id, rr.position",
        )
        .bind(self.family_id)
        .fetch_all(self.db)
        .await?;

        let mut rules_by_series: HashMap<Uuid, Vec<Row>> = HashMap::new();
        for rule in rules {
            rules_by_series
                .entry(rule.recurring_transaction_id)
                .or_default()
                .push(rule);
        }

        self.series.clear();
        for row in rows {
            let series_rules = rules_by_series
                .get(&row.id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let per_year = Schedule::from_row(&row, series_rules)?.occurrences_per_year();
            let info = SeriesInfo {
                cycle_days: cycle_length(per_year),
                row,
            };
            self.series.insert(info.row.id, info);
        }

        self.references.clear();
        for info in self.series.values() {
            let row = &info.row;
            if row.status != RecurringStatus::Active || row.bill_type == BillType::Income {
                continue;
            }
            let (Some(account_id), Some(reference)) = (row.account_id, series::bank_reference(row))
            else {
                continue;
            };
            let needle = normalize_name(reference);
            if needle.chars().count() >= MIN_REFERENCE_LENGTH {
                self.references
                    .entry(account_id)
                    .or_default()
                    .push((row.id, needle));
            }
        }
        Ok(())
    }

    /// The occurrence with its series, when the family owns it.
    async fn occurrence_of(&self, occurrence_id: Uuid) -> Result<Option<Occ>, MatcherError> {
        let row: Option<RecurringOccurrence> =
            sqlx::query_as("SELECT * FROM recurring_occurrences WHERE id = $1 AND family_id = $2")
                .bind(occurrence_id)
                .bind(self.family_id)
                .fetch_optional(self.db)
                .await?;
        Ok(row.and_then(|row| self.with_series(row)))
    }

    fn with_series(&self, row: RecurringOccurrence) -> Option<Occ> {
        let series = self.series.get(&row.recurring_transaction_id)?.clone();
        Some(Occ { row, series })
    }

    /// The family's entry with the given id, as the matcher reads it.
    async fn entry_of(&self, entry_id: Uuid) -> Result<Option<EntryView>, MatcherError> {
        let row: Option<EntryRow> =
            sqlx::query_as(candidate_entry_sql!("WHERE a.family_id = $1 AND e.id = $2"))
                .bind(self.family_id)
                .bind(entry_id)
                .fetch_optional(self.db)
                .await?;
        Ok(row.and_then(EntryView::from_row))
    }

    /// Open occurrences of series that are not ended, in due-date order.
    async fn open_occurrences(&self) -> Result<Vec<Occ>, MatcherError> {
        let rows: Vec<RecurringOccurrence> = sqlx::query_as(
            "SELECT o.* FROM recurring_occurrences o \
             JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
             WHERE o.family_id = $1 AND o.status = 'scheduled' AND rt.status <> 'ended' \
             ORDER BY o.due_on, o.id",
        )
        .bind(self.family_id)
        .fetch_all(self.db)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| self.with_series(row))
            .collect())
    }

    /// Settled cycles of bills that carry a bank reference: they stay candidates for further
    /// reference payments. A live run only sees cycles near the lookback.
    async fn paid_reference_occurrences(
        &self,
        include_closed_window: bool,
    ) -> Result<Vec<Occ>, MatcherError> {
        let floor =
            self.clock.today - chrono::Duration::days(REFERENCE_LOOKBACK_DAYS + MAX_CYCLE_DAYS);
        let rows: Vec<RecurringOccurrence> = sqlx::query_as(
            "SELECT o.* FROM recurring_occurrences o \
             JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
             WHERE o.family_id = $1 AND o.status = 'paid' AND rt.status = 'active' \
               AND rt.matcher_hints->>'bank_reference' IS NOT NULL \
               AND ($2 OR o.due_on >= $3) \
             ORDER BY o.due_on, o.id",
        )
        .bind(self.family_id)
        .bind(include_closed_window)
        .bind(floor)
        .fetch_all(self.db)
        .await?;

        let mut occurrences = Vec::new();
        for occ in rows.into_iter().filter_map(|row| self.with_series(row)) {
            if include_closed_window {
                occurrences.push(occ);
                continue;
            }
            let floor = self.clock.today
                - chrono::Duration::days(REFERENCE_LOOKBACK_DAYS + occ.series.cycle_days);
            if occ.row.due_on >= floor {
                occurrences.push(occ);
            }
        }
        Ok(occurrences)
    }

    /// `(series id, entry id)` pairs the person rejected.
    async fn rejected_pairs(&self) -> Result<HashSet<(Uuid, Uuid)>, MatcherError> {
        let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT r.recurring_transaction_id, r.entry_id FROM recurring_match_rejections r \
             JOIN recurring_transactions rt ON rt.id = r.recurring_transaction_id \
             WHERE rt.family_id = $1",
        )
        .bind(self.family_id)
        .fetch_all(self.db)
        .await?;
        Ok(pairs.into_iter().collect())
    }

    /// Entries that already pay a bill (confirmed allocations of series that are not ended).
    async fn confirmed_entry_ids(&self) -> Result<HashSet<Uuid>, MatcherError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT a.entry_id FROM recurring_allocations a \
             JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
             JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
             WHERE a.state = 'confirmed' AND a.entry_id IS NOT NULL \
               AND o.family_id = $1 AND rt.status <> 'ended'",
        )
        .bind(self.family_id)
        .fetch_all(self.db)
        .await?;
        Ok(ids.into_iter().collect())
    }

    /// `collect_candidates`: every scored pairing that clears the high tier, grouped by entry and
    /// series.
    async fn collect_candidates(
        &mut self,
        include_closed_window: bool,
    ) -> Result<Vec<Candidate>, MatcherError> {
        let mut occurrences = self.open_occurrences().await?;
        occurrences.extend(
            self.paid_reference_occurrences(include_closed_window)
                .await?,
        );
        if occurrences.is_empty() {
            return Ok(Vec::new());
        }

        let rejected = self.rejected_pairs().await?;
        let allocated = self.confirmed_entry_ids().await?;

        let mut by_series: Vec<(Uuid, Vec<Occ>)> = Vec::new();
        let mut index: HashMap<Uuid, usize> = HashMap::new();
        let mut earliest_due: HashMap<Uuid, NaiveDate> = HashMap::new();
        for occ in occurrences.iter() {
            let due = occ.effective_due();
            let slot = earliest_due.entry(occ.series_id()).or_insert(due);
            *slot = (*slot).min(due);
            match index.get(&occ.series_id()) {
                Some(position) => by_series[*position].1.push(occ.clone()),
                None => {
                    index.insert(occ.series_id(), by_series.len());
                    by_series.push((occ.series_id(), vec![occ.clone()]));
                }
            }
        }

        let entries = self
            .entries_for(&occurrences, include_closed_window)
            .await?;

        let mut candidates = Vec::new();
        for entry in entries {
            if allocated.contains(&entry.row.id) {
                continue;
            }
            for (series_id, series_occurrences) in &by_series {
                let series_row = series_occurrences[0].series.row.clone();
                if rejected.contains(&(*series_id, entry.row.id)) {
                    continue;
                }
                if !self.identity_matches(&series_row, &entry).await? {
                    continue;
                }

                // The bill's own reference on the payment pairs it with any cycle.
                let reference_hit = self.matched_reference(&series_row, &entry).await?.is_some();
                let earliest = earliest_due.get(series_id).copied();
                if reference_hit && self.before_first_cycle(&series_row, &entry, earliest) {
                    continue;
                }

                for occ in series_occurrences {
                    if !reference_hit && !self.within_window(occ, &entry) {
                        continue;
                    }
                    let (confidence, signals) = self.score(occ, &entry).await?;
                    if confidence < HIGH_TIER {
                        continue;
                    }
                    // A settled cycle only takes further payments the reference vouches for.
                    if occ.paid() && signals.reference().is_none() {
                        continue;
                    }
                    candidates.push(Candidate {
                        occ: occ.clone(),
                        entry: entry.clone(),
                        confidence,
                        signals,
                    });
                }
            }
        }
        Ok(candidates)
    }

    /// `entries_for`: the family's entries inside the occurrences' windows, plus the entries that
    /// carry a bill's reference wherever they fall in time.
    async fn entries_for(
        &mut self,
        occurrences: &[Occ],
        include_closed_window: bool,
    ) -> Result<Vec<EntryView>, MatcherError> {
        let today = self.clock.today;
        let windows: Vec<Window> = occurrences.iter().map(|occ| self.window_for(occ)).collect();
        let window_min = windows
            .iter()
            .map(|window| window.start)
            .min()
            .unwrap_or(today);
        let mut window_max = windows
            .iter()
            .map(|window| window.end)
            .max()
            .unwrap_or(today);
        if !include_closed_window && window_max > today {
            window_max = today;
        }

        let reference_floor = if include_closed_window {
            occurrences
                .iter()
                .map(Occ::effective_due)
                .min()
                .unwrap_or(today)
                - chrono::Duration::days(400)
        } else {
            today - chrono::Duration::days(REFERENCE_LOOKBACK_DAYS)
        };

        let mut source_accounts: Vec<Uuid> = occurrences
            .iter()
            .filter(|occ| series::is_transfer(&occ.series.row))
            .filter_map(|occ| occ.series.row.account_id)
            .collect();
        source_accounts.sort();
        source_accounts.dedup();
        let preload_from = window_min.min(reference_floor);
        let preload_to = window_max.max(today);
        self.preload_transfer_destinations(&source_accounts, preload_from, preload_to)
            .await?;

        let mut entries: Vec<EntryView> = Vec::new();
        let mut seen: HashSet<Uuid> = HashSet::new();
        let transfer_ids: Vec<Uuid> = self.transfer_destinations.keys().copied().collect();

        let by_window: Vec<EntryRow> = sqlx::query_as(candidate_entry_sql!(
            "\
             WHERE a.family_id = $1 AND e.entryable_type = 'Transaction' \
               AND (e.excluded = FALSE OR EXISTS (SELECT 1 FROM entries ce WHERE ce.parent_entry_id = e.id)) \
               AND (t.kind::text <> ALL($2) OR t.id = ANY($3)) \
               AND e.id NOT IN (SELECT a2.entry_id FROM recurring_allocations a2 \
                    JOIN recurring_occurrences o2 ON o2.id = a2.recurring_occurrence_id \
                    JOIN recurring_transactions rt2 ON rt2.id = o2.recurring_transaction_id \
                    WHERE a2.state = 'confirmed' AND a2.entry_id IS NOT NULL \
                      AND o2.family_id = $1 AND rt2.status <> 'ended') \
               AND e.date BETWEEN $4 AND $5 \
             ORDER BY e.id"
        ))
        .bind(self.family_id)
        .bind(TRANSFER_KINDS.map(str::to_string).to_vec())
        .bind(&transfer_ids)
        .bind(window_min)
        .bind(window_max)
        .fetch_all(self.db)
        .await?;
        for row in by_window {
            let Some(entry) = EntryView::from_row(row) else {
                continue;
            };
            if seen.insert(entry.row.id) {
                entries.push(entry);
            }
        }

        for entry in self
            .reference_entries(occurrences, reference_floor, &transfer_ids)
            .await?
        {
            if seen.insert(entry.row.id) {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// `reference_entries`: entries whose note carries a bill's reference, in the account the bill
    /// pays from. SQL narrows them; the exact call is made by the matcher's identity checks.
    async fn reference_entries(
        &self,
        occurrences: &[Occ],
        floor: NaiveDate,
        transfer_ids: &[Uuid],
    ) -> Result<Vec<EntryView>, MatcherError> {
        let mut seen_series = HashSet::new();
        let mut accounts = Vec::new();
        let mut needles = Vec::new();
        for occ in occurrences {
            let row = &occ.series.row;
            if !seen_series.insert(row.id) {
                continue;
            }
            let Some(account_id) = row.account_id else {
                continue;
            };
            if row.bill_type == BillType::Income {
                continue;
            }
            accounts.push(account_id);
            if let Some(reference) = series::bank_reference(row) {
                let needle = normalize_name(reference);
                if needle.chars().count() >= MIN_REFERENCE_LENGTH && !needles.contains(&needle) {
                    needles.push(needle);
                }
            }
        }
        accounts.sort();
        accounts.dedup();
        if needles.is_empty() {
            return Ok(Vec::new());
        }
        let patterns: Vec<String> = needles.iter().map(|needle| like_pattern(needle)).collect();

        let rows: Vec<EntryRow> = sqlx::query_as(candidate_entry_sql!(
            "\
             WHERE a.family_id = $1 AND e.entryable_type = 'Transaction' \
               AND (e.excluded = FALSE OR EXISTS (SELECT 1 FROM entries ce WHERE ce.parent_entry_id = e.id)) \
               AND (t.kind::text <> ALL($2) OR t.id = ANY($3)) \
               AND e.id NOT IN (SELECT a2.entry_id FROM recurring_allocations a2 \
                    JOIN recurring_occurrences o2 ON o2.id = a2.recurring_occurrence_id \
                    JOIN recurring_transactions rt2 ON rt2.id = o2.recurring_transaction_id \
                    WHERE a2.state = 'confirmed' AND a2.entry_id IS NOT NULL \
                      AND o2.family_id = $1 AND rt2.status <> 'ended') \
               AND e.account_id = ANY($4) AND e.date BETWEEN $5 AND $6 \
               AND (e.notes ILIKE ANY($7) OR t.id IN (\
                    SELECT tr.outflow_transaction_id FROM transfers tr \
                    JOIN entries ie ON ie.entryable_id = tr.inflow_transaction_id AND ie.entryable_type = 'Transaction' \
                    WHERE ie.notes ILIKE ANY($7))) \
             ORDER BY e.id"
        ))
        .bind(self.family_id)
        .bind(TRANSFER_KINDS.map(str::to_string).to_vec())
        .bind(transfer_ids)
        .bind(&accounts)
        .bind(floor)
        .bind(self.clock.today)
        .bind(&patterns)
        .fetch_all(self.db)
        .await?;
        Ok(rows.into_iter().filter_map(EntryView::from_row).collect())
    }

    /// `preload_transfer_destinations`: the transfers leaving the given accounts in the date range,
    /// with the account and note of their receiving side.
    async fn preload_transfer_destinations(
        &mut self,
        account_ids: &[Uuid],
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<(), MatcherError> {
        self.transfer_destinations_complete = true;
        if account_ids.is_empty() {
            return Ok(());
        }
        let rows: Vec<(Uuid, Uuid, Option<String>)> = sqlx::query_as(
            "SELECT tr.outflow_transaction_id, ie.account_id, ie.notes FROM transfers tr \
             JOIN entries oe ON oe.entryable_id = tr.outflow_transaction_id AND oe.entryable_type = 'Transaction' \
             JOIN entries ie ON ie.entryable_id = tr.inflow_transaction_id AND ie.entryable_type = 'Transaction' \
             WHERE oe.account_id = ANY($1) AND oe.date BETWEEN $2 AND $3",
        )
        .bind(account_ids)
        .bind(from)
        .bind(to)
        .fetch_all(self.db)
        .await?;
        for (outflow_id, account_id, notes) in rows {
            self.transfer_destinations
                .insert(outflow_id, Some(account_id));
            self.transfer_inflow_notes.insert(outflow_id, notes);
        }
        Ok(())
    }

    /// `transfer_destination`: the account the entry pays into when it is a transfer outflow. Read
    /// from the preload when it ran; otherwise looked up on demand.
    async fn transfer_destination(
        &mut self,
        entry: &EntryView,
    ) -> Result<Option<Uuid>, MatcherError> {
        let Some(transaction_id) = entry.transaction_id() else {
            return Ok(None);
        };
        if let Some(destination) = self.transfer_destinations.get(&transaction_id) {
            return Ok(*destination);
        }
        if self.transfer_destinations_complete {
            return Ok(None);
        }
        let row: Option<(Uuid, Option<String>)> = sqlx::query_as(
            "SELECT ie.account_id, ie.notes FROM transfers tr \
             JOIN entries ie ON ie.entryable_id = tr.inflow_transaction_id AND ie.entryable_type = 'Transaction' \
             WHERE tr.outflow_transaction_id = $1 LIMIT 1",
        )
        .bind(transaction_id)
        .fetch_optional(self.db)
        .await?;
        let (account, notes) = match row {
            Some((account_id, notes)) => (Some(account_id), notes),
            None => (None, None),
        };
        self.transfer_inflow_notes.insert(transaction_id, notes);
        self.transfer_destinations.insert(transaction_id, account);
        Ok(account)
    }

    /// `apply`: writes the candidates in order of reference, confidence and id, each entry at most
    /// once per run and each occurrence once, except that reference matches may add more payments.
    async fn apply(
        &mut self,
        candidates: Vec<Candidate>,
        suggest: bool,
    ) -> Result<u64, MatcherError> {
        let pruned = self.prune_to_nearest_per_series(candidates);
        let candidate_entry_ids: HashSet<Uuid> = pruned.iter().map(|c| c.entry.row.id).collect();
        let mut ordered = pruned;
        ordered.sort_by_key(|candidate| {
            let parent_competes = candidate
                .entry
                .row
                .parent_entry_id
                .is_some_and(|parent| candidate_entry_ids.contains(&parent));
            (
                u8::from(parent_competes),
                u8::from(!candidate.reference_matched()),
                Reverse(candidate.confidence),
                candidate.occ.id(),
                candidate.entry.row.id,
            )
        });

        let mut taken_entries: HashSet<Uuid> = HashSet::new();
        let mut taken_occurrences: HashSet<Uuid> = HashSet::new();
        let mut written = 0;
        for candidate in ordered.clone() {
            if taken_entries.contains(&candidate.entry.row.id) {
                continue;
            }
            if !candidate.reference_matched() && taken_occurrences.contains(&candidate.occ.id()) {
                continue;
            }
            let Some(tier) = tier_for(&candidate, &ordered) else {
                continue;
            };
            if tier == Tier::High && !suggest {
                continue;
            }
            if !self.write_allocation(&candidate, tier).await? {
                continue;
            }
            taken_entries.insert(candidate.entry.row.id);
            taken_occurrences.insert(candidate.occ.id());
            written += 1;
        }
        Ok(written)
    }

    /// `write_allocation`: false when the occurrence should stay open to the next candidate.
    async fn write_allocation(
        &self,
        candidate: &Candidate,
        tier: Tier,
    ) -> Result<bool, MatcherError> {
        let allocator = Allocator::new(self.family_id, candidate.occ.id(), self.clock);
        let input = MatchInput {
            entry_id: candidate.entry.row.id,
            state: if tier == Tier::Exact {
                AllocationState::Confirmed
            } else {
                AllocationState::Suggested
            },
            // Reference bonuses can push the raw score past 1; the column is a probability.
            confidence: candidate.confidence.min(Decimal::ONE),
            signals: candidate.signals.to_json(),
        };
        match allocator.allocate_matched(self.db, input).await {
            Ok(_) => Ok(true),
            // The other side of a split already pays a bill: this entry is not money the occurrence
            // can have, but another charge still can.
            Err(AllocatorError::SplitCounterpartAllocated(_)) => Ok(false),
            // Rejected (Unlink or "Not this one") while this run was underway.
            Err(AllocatorError::RejectedPair) => Ok(false),
            // Already allocated by an earlier run, or another occurrence took the entry's capacity.
            Err(AllocatorError::Db(sqlx::Error::Database(error)))
                if error.code().as_deref() == Some("23505") =>
            {
                Ok(true)
            }
            Err(error) if error.is_over_allocation() => Ok(true),
            Err(error) => Err(error.into()),
        }
    }

    /// `prune_to_nearest_per_series`: within one series an entry pairs only with its nearest open
    /// occurrence. A reference payment goes to the oldest open cycle whose window covers it.
    fn prune_to_nearest_per_series(&self, candidates: Vec<Candidate>) -> Vec<Candidate> {
        let mut groups: Vec<Vec<Candidate>> = Vec::new();
        let mut index: HashMap<(Uuid, Uuid), usize> = HashMap::new();
        for candidate in candidates {
            let key = (candidate.entry.row.id, candidate.occ.series_id());
            match index.get(&key) {
                Some(position) => groups[*position].push(candidate),
                None => {
                    index.insert(key, groups.len());
                    groups.push(vec![candidate]);
                }
            }
        }

        let (reference_groups, plain_groups): (Vec<_>, Vec<_>) = groups
            .into_iter()
            .partition(|group| group[0].reference_matched());

        let mut picks: Vec<Candidate> = plain_groups
            .iter()
            .map(|group| nearest_candidate(group))
            .collect();

        let mut reference_groups = reference_groups;
        reference_groups.sort_by_key(|group| (group[0].entry.date, group[0].entry.row.id));
        let mut claimed: HashSet<Uuid> = HashSet::new();
        for group in &reference_groups {
            let open_in_window = group
                .iter()
                .filter(|candidate| {
                    !claimed.contains(&candidate.occ.id())
                        && self.claimable_open(&candidate.occ, &candidate.entry)
                })
                .min_by_key(|candidate| candidate.occ.effective_due())
                .cloned();
            let pick = open_in_window.unwrap_or_else(|| nearest_candidate(group));
            claimed.insert(pick.occ.id());
            picks.push(pick);
        }
        picks
    }

    /// Reads the family's reconcilable allocations and releases or re-homes those that the bank
    /// reference contradicts or identifies. Only runs when a bill carries a reference.
    async fn reconcile_reference_allocations(&mut self) -> Result<(), MatcherError> {
        if !self.reference_bills() {
            return Ok(());
        }
        let reconcilable = self.reconcilable_allocations().await?;

        let mut rehomes: Vec<Reconcilable> = Vec::new();
        for item in reconcilable {
            let series = item.occ.series.row.clone();
            if series.status != RecurringStatus::Active {
                continue;
            }
            self.reconcile_checks.push(item.entry.row.id);

            if self.contradicted_allocation(&series, &item.entry).await? {
                if self.releasable_cycle(&item.occ) {
                    Allocator::new(self.family_id, item.occ.id(), self.clock)
                        .unallocate(self.db, item.allocation.id)
                        .await?;
                }
            } else if json_present(item.allocation.match_signals.get("reference"))
                && self
                    .matched_reference(&series, &item.entry)
                    .await?
                    .is_some()
            {
                rehomes.push(item);
            }
        }

        // Oldest payment first, each against the cycles as the moves before it left them.
        rehomes.sort_by_key(|item| (item.entry.date, item.entry.row.id));
        for item in rehomes {
            match self.rehome_reference_allocation(&item).await {
                Ok(()) => {}
                // The target cycle already holds this entry; the allocation stays where it is.
                Err(MatcherError::Db(error)) if is_unique_violation(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Whether some active bill carries a bank reference.
    fn reference_bills(&self) -> bool {
        self.series.values().any(|info| {
            info.row.status == RecurringStatus::Active
                && series::bank_reference(&info.row).is_some()
        })
    }

    /// The confirmed auto allocations reconciliation acts on: those on a reference-only bill, those a
    /// reference identified, and those whose note names some bill's reference.
    async fn reconcilable_allocations(&self) -> Result<Vec<Reconcilable>, MatcherError> {
        let needles: Vec<String> = self
            .references
            .values()
            .flatten()
            .map(|(_, needle)| needle.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let accounts: Vec<Uuid> = self.references.keys().copied().collect();
        let patterns: Vec<String> = needles.iter().map(|needle| like_pattern(needle)).collect();

        let allocations: Vec<RecurringAllocation> = sqlx::query_as(
            "SELECT a.* FROM recurring_allocations a \
             JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
             JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
             WHERE o.family_id = $1 AND a.state = 'confirmed' AND a.source = 'auto_matched' \
               AND a.entry_id IS NOT NULL \
               AND (rt.matcher_hints->>'reference_only' = 'true' \
                    OR a.match_signals->>'reference' IS NOT NULL \
                    OR (cardinality($2::text[]) > 0 AND a.entry_id IN (\
                        SELECT e.id FROM entries e \
                        JOIN accounts ac ON ac.id = e.account_id \
                        JOIN transactions t ON t.id = e.entryable_id \
                        WHERE ac.family_id = $1 AND e.entryable_type = 'Transaction' \
                          AND e.account_id = ANY($3) \
                          AND (e.notes ILIKE ANY($2) OR t.id IN (\
                               SELECT tr.outflow_transaction_id FROM transfers tr \
                               JOIN entries ie ON ie.entryable_id = tr.inflow_transaction_id AND ie.entryable_type = 'Transaction' \
                               WHERE ie.notes ILIKE ANY($2))))))\
             ORDER BY a.id",
        )
        .bind(self.family_id)
        .bind(&patterns)
        .bind(&accounts)
        .fetch_all(self.db)
        .await?;

        let mut items = Vec::new();
        for allocation in allocations {
            let Some(occ) = self
                .occurrence_of(allocation.recurring_occurrence_id)
                .await?
            else {
                continue;
            };
            let Some(entry_id) = allocation.entry_id else {
                continue;
            };
            let Some(entry) = self.entry_of(entry_id).await? else {
                continue;
            };
            items.push(Reconcilable {
                allocation,
                occ,
                entry,
            });
        }
        Ok(items)
    }

    /// `contradicted_allocation?`: the payment's note contradicts the allocation's series.
    async fn contradicted_allocation(
        &mut self,
        series: &RecurringTransaction,
        entry: &EntryView,
    ) -> Result<bool, MatcherError> {
        if series::reference_only(series) {
            return Ok(!self.reference_only_identity(series, entry).await?);
        }
        Ok(self.matched_reference(series, entry).await?.is_none()
            && self.conflicting_reference(series, entry).await?)
    }

    /// Open cycles and the one a person would call the current month's; older settled cycles are
    /// history.
    fn releasable_cycle(&self, occ: &Occ) -> bool {
        occ.scheduled()
            || occ.effective_due()
                > self.clock.today - chrono::Duration::days(occ.series.cycle_days)
    }

    /// `rehome_reference_allocation!`: moves a reference payment to the cycle the reference picks.
    async fn rehome_reference_allocation(
        &mut self,
        item: &Reconcilable,
    ) -> Result<(), MatcherError> {
        let current = &item.occ;
        let Some(target) = self
            .target_cycle(&current.series.clone(), &item.entry)
            .await?
        else {
            return Ok(());
        };
        if target.id() == current.id() {
            return Ok(());
        }
        if !self.rehome_target(&target, current, &item.entry) {
            return Ok(());
        }
        self.move_allocation(&item.allocation, current, &target, &item.entry)
            .await
    }

    fn rehome_target(&self, target: &Occ, current: &Occ, entry: &EntryView) -> bool {
        if target.scheduled() && self.within_window(target, entry) {
            target.effective_due() < current.effective_due()
        } else {
            self.cycle_distance(target, entry) < self.cycle_distance(current, entry)
        }
    }

    /// `target_cycle`: the cycle a reference payment belongs to, among the bill's open and paid cycles.
    async fn target_cycle(
        &self,
        series: &SeriesInfo,
        entry: &EntryView,
    ) -> Result<Option<Occ>, MatcherError> {
        let rows: Vec<RecurringOccurrence> = sqlx::query_as(
            "SELECT * FROM recurring_occurrences WHERE recurring_transaction_id = $1 \
             AND status IN ('scheduled', 'paid') ORDER BY due_on, id",
        )
        .bind(series.row.id)
        .fetch_all(self.db)
        .await?;
        let cycles: Vec<Occ> = rows
            .into_iter()
            .map(|row| Occ {
                row,
                series: series.clone(),
            })
            .collect();
        Ok(self.pick_cycle(&cycles, entry))
    }

    /// `pick_cycle`: the oldest open cycle whose window covers the payment, else the nearest one.
    fn pick_cycle(&self, cycles: &[Occ], entry: &EntryView) -> Option<Occ> {
        let open_in_window = cycles
            .iter()
            .filter(|occ| self.claimable_open(occ, entry))
            .min_by_key(|occ| occ.effective_due());
        if let Some(occ) = open_in_window {
            return Some(occ.clone());
        }
        cycles
            .iter()
            .min_by_key(|occ| (self.cycle_distance(occ, entry), u8::from(occ.paid())))
            .cloned()
    }

    /// `claimable_open?`: an open cycle a late payment can still be for.
    fn claimable_open(&self, occ: &Occ, entry: &EntryView) -> bool {
        occ.scheduled()
            && self.within_window(occ, entry)
            && (entry.date - occ.effective_due()).num_days() < occ.series.cycle_days
    }

    fn cycle_distance(&self, occ: &Occ, entry: &EntryView) -> i64 {
        (entry.date - occ.effective_due()).num_days().abs()
    }

    /// `move_allocation!`: moves one allocation between cycles, with both cycles' close state, in one
    /// transaction. Occurrence locks are taken in id order, then the entry lock.
    async fn move_allocation(
        &self,
        allocation: &RecurringAllocation,
        from: &Occ,
        to: &Occ,
        entry: &EntryView,
    ) -> Result<(), MatcherError> {
        let mut tx = self.db.begin().await?;
        sqlx::query(
            "SELECT id FROM recurring_occurrences WHERE id = ANY($1) ORDER BY id FOR UPDATE",
        )
        .bind([from.id(), to.id()].as_slice())
        .fetch_all(&mut *tx)
        .await?;
        db::advisory_xact_lock_ints(
            &mut tx,
            lock_namespace::RECURRING_ENTRY,
            entry_lock_id(&entry.row),
        )
        .await?;
        // Suggestions the entry holds are dropped first: a confirmed payment replaces them.
        sqlx::query(
            "DELETE FROM recurring_allocations WHERE entry_id = $1 AND state = 'suggested'",
        )
        .bind(entry.row.id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE recurring_allocations SET recurring_occurrence_id = $2, updated_at = $3 WHERE id = $1")
            .bind(allocation.id)
            .bind(to.id())
            .bind(self.clock.now)
            .execute(&mut *tx)
            .await?;
        refresh_close_state(&mut tx, from.id(), &from.series.row, self.clock).await?;
        refresh_close_state(&mut tx, to.id(), &to.series.row, self.clock).await?;
        tx.commit().await?;
        Ok(())
    }

    /// `close_reference_settled!`: cycles whose payment the bank reference identified are settled,
    /// whatever it amounted to. Cycles linked before that rule existed are closed here.
    async fn close_reference_settled(&mut self) -> Result<(), MatcherError> {
        let rows: Vec<RecurringOccurrence> = sqlx::query_as(
            "SELECT o.* FROM recurring_occurrences o \
             WHERE o.family_id = $1 AND o.status = 'scheduled' \
               AND o.id IN (SELECT a.recurring_occurrence_id FROM recurring_allocations a \
                            WHERE a.state = 'confirmed' AND a.match_signals->>'reference' IS NOT NULL) \
             ORDER BY o.due_on, o.id",
        )
        .bind(self.family_id)
        .fetch_all(self.db)
        .await?;
        let mut conn = self.db.acquire().await?;
        for row in rows {
            let Some(series) = self.series.get(&row.recurring_transaction_id) else {
                continue;
            };
            refresh_close_state(&mut conn, row.id, &series.row, self.clock).await?;
        }
        Ok(())
    }

    /// `identity_matches?`: the hard filters (currency, account, sign, transfer leg) and the identity
    /// (merchant, a known name, or the bank reference).
    async fn identity_matches(
        &mut self,
        row: &RecurringTransaction,
        entry: &EntryView,
    ) -> Result<bool, MatcherError> {
        if entry.row.currency.as_deref() != Some(row.currency.as_str()) {
            return Ok(false);
        }
        if row
            .account_id
            .is_some_and(|account| entry.row.account_id != account)
        {
            return Ok(false);
        }
        if (row.amount > Decimal::ZERO) != (entry.row.amount > Decimal::ZERO) {
            return Ok(false);
        }
        if series::reference_only(row) {
            return self.reference_only_identity(row, entry).await;
        }
        if series::is_transfer(row) {
            return Ok(self.transfer_destination(entry).await? == row.destination_account_id);
        }
        if entry.transfer {
            return Ok(false);
        }
        if self.reference_identity(row, entry).await? {
            return Ok(true);
        }
        match row.merchant_id {
            Some(merchant) => Ok(entry.merchant_id == Some(merchant)),
            None => Ok(named_on(row, entry)),
        }
    }

    /// `reference_identity?`: the bank reference in the note names the payee, unless the series is
    /// bound to a different merchant.
    async fn reference_identity(
        &mut self,
        row: &RecurringTransaction,
        entry: &EntryView,
    ) -> Result<bool, MatcherError> {
        if self.matched_reference(row, entry).await?.is_none() {
            return Ok(false);
        }
        let contrary = match (row.merchant_id, entry.merchant_id) {
            (Some(series_merchant), Some(entry_merchant)) => entry_merchant != series_merchant,
            _ => false,
        };
        Ok(!contrary)
    }

    /// `reference_only_identity?`: for a reference-only series the reference is the whole identity;
    /// a recurring transfer also keeps its account pair.
    async fn reference_only_identity(
        &mut self,
        row: &RecurringTransaction,
        entry: &EntryView,
    ) -> Result<bool, MatcherError> {
        if series::is_transfer(row) {
            if self.transfer_destination(entry).await? != row.destination_account_id {
                return Ok(false);
            }
        } else if entry.transfer {
            return Ok(false);
        }
        Ok(self.matched_reference(row, entry).await?.is_some())
    }

    /// `repair_identity?`: looser than `identity_matches?`, for a reposted entry whose descriptor
    /// changed. The hard filters still hold.
    async fn repair_identity(
        &mut self,
        row: &RecurringTransaction,
        entry: &EntryView,
    ) -> Result<bool, MatcherError> {
        if (row.amount > Decimal::ZERO) != (entry.row.amount > Decimal::ZERO) {
            return Ok(false);
        }
        if !series::is_transfer(row) && entry.transfer {
            return Ok(false);
        }
        if series::reference_only(row) {
            return self.reference_only_identity(row, entry).await;
        }
        if series::is_transfer(row) {
            return Ok(self.transfer_destination(entry).await? == row.destination_account_id);
        }
        if self.reference_identity(row, entry).await? {
            return Ok(true);
        }
        if let (Some(series_merchant), Some(entry_merchant)) = (row.merchant_id, entry.merchant_id)
        {
            return Ok(entry_merchant == series_merchant);
        }
        // As in score: a payment naming another bill's reference is that bill's.
        if named_on(row, entry) && !self.conflicting_reference(row, entry).await? {
            return Ok(true);
        }

        let candidate = normalize_name(&entry.row.name);
        Ok(series::known_names(row).iter().any(|known| {
            candidate == *known
                || candidate.starts_with(known.as_str())
                || known.starts_with(&candidate)
        }))
    }

    /// `matched_reference`: the series' bank reference when the entry's note carries it, else `None`.
    /// Needs an account-scoped, non-income series.
    async fn matched_reference(
        &mut self,
        row: &RecurringTransaction,
        entry: &EntryView,
    ) -> Result<Option<String>, MatcherError> {
        if row.bill_type == BillType::Income || row.account_id.is_none() {
            return Ok(None);
        }
        let Some(reference) = series::bank_reference(row) else {
            return Ok(None);
        };
        let needle = normalize_name(reference);
        if needle.chars().count() < MIN_REFERENCE_LENGTH {
            return Ok(None);
        }
        let texts = self.note_texts(row, entry).await?;
        if texts
            .iter()
            .any(|text| normalize_name(text).contains(&needle))
        {
            Ok(Some(reference.to_string()))
        } else {
            Ok(None)
        }
    }

    /// `conflicting_reference?`: another active bill on the entry's account carries a reference the
    /// note names.
    async fn conflicting_reference(
        &mut self,
        row: &RecurringTransaction,
        entry: &EntryView,
    ) -> Result<bool, MatcherError> {
        if row.bill_type == BillType::Income {
            return Ok(false);
        }
        let Some(others) = self.references.get(&entry.row.account_id).cloned() else {
            return Ok(false);
        };
        let texts: Vec<String> = self
            .note_texts(row, entry)
            .await?
            .iter()
            .map(|text| normalize_name(text))
            .collect();
        Ok(others.iter().any(|(series_id, needle)| {
            *series_id != row.id && texts.iter().any(|text| text.contains(needle.as_str()))
        }))
    }

    /// `note_texts`: the entry's own note, plus the receiving side's for a recurring transfer.
    async fn note_texts(
        &mut self,
        row: &RecurringTransaction,
        entry: &EntryView,
    ) -> Result<Vec<String>, MatcherError> {
        let mut texts: Vec<String> = Vec::new();
        if let Some(notes) = &entry.row.notes {
            texts.push(notes.clone());
        }
        if series::is_transfer(row) && self.transfer_destination(entry).await?.is_some() {
            let inflow = entry
                .transaction_id()
                .and_then(|transaction_id| self.transfer_inflow_notes.get(&transaction_id).cloned())
                .flatten();
            texts.extend(inflow);
        }
        texts.retain(|text| !text.trim().is_empty());
        Ok(texts)
    }

    /// `expected_for`: the occurrence's resolved expected amount, memoized per run.
    async fn expected_for(&mut self, occ: &Occ) -> Result<Decimal, MatcherError> {
        if let Some(expected) = self.expected.get(&occ.id()) {
            return Ok(*expected);
        }
        let mut conn = self.db.acquire().await?;
        let expected =
            occurrence::resolve_expected_amount(&mut conn, &occ.row, &occ.series.row).await?;
        self.expected.insert(occ.id(), expected);
        Ok(expected)
    }

    /// `score`: the confidence of an entry against an occurrence and the signals behind it. A zero
    /// means the amount fell outside tolerance, or another bill's reference excludes the pairing.
    async fn score(
        &mut self,
        occ: &Occ,
        entry: &EntryView,
    ) -> Result<(Decimal, Signals), MatcherError> {
        let mut signals = Signals::default();
        let row = occ.series.row.clone();
        let expected = self.expected_for(occ).await?;
        let reference = self.matched_reference(&row, entry).await?;

        // Another bill's reference on this payment, and not this bill's own, excludes the candidate.
        if reference.is_none() && self.conflicting_reference(&row, entry).await? {
            return Ok((Decimal::ZERO, signals));
        }

        let (identity_key, identity_weight) = if series::is_transfer(&row) {
            ("transfer", Decimal::new(40, 2))
        } else if row.merchant_id.is_some() {
            ("merchant", Decimal::new(40, 2))
        } else {
            ("name", Decimal::new(35, 2))
        };
        // Reference-only: the reference takes the identity's points, and name or merchant give none.
        let reference_only = series::reference_only(&row);
        if !reference_only {
            signals.set(identity_key, identity_weight);
        }

        match amount_score(&row, expected, entry.row.amount.abs()) {
            Some(amount) => signals.set("amount", amount),
            None => {
                // Outside tolerance kills a candidate, unless the reference vouches for it.
                if reference.is_none() {
                    return Ok((Decimal::ZERO, signals));
                }
                signals.set("amount", Decimal::ZERO);
            }
        }

        signals.set("date", self.date_score(occ, entry.date));
        if row.account_id.is_none() || row.account_id == Some(entry.row.account_id) {
            signals.set("account", Decimal::new(10, 2));
        }

        let mut total = signals.total();
        if let Some(reference) = reference {
            total += if reference_only {
                identity_weight
            } else {
                REFERENCE_BONUS
            };
            // Whatever the amount scored, a reference match is at least exact tier.
            total = total.max(EXACT_TIER);
            signals.reference = Some(reference);
        }
        Ok((money::round(total, 4), signals))
    }

    /// `window_for`: the occurrence's date window, snooze-aware and clamped so adjacent occurrences
    /// of one series cannot both claim an entry. Overdue occurrences stay matchable to today.
    fn window_for(&self, occ: &Occ) -> Window {
        let cycle_days = occ.series.cycle_days;
        let half_cycle = ((cycle_days - 1) / 2).max(1);
        let early = i64::from(occ.series.row.match_days_early).min(half_cycle);
        let late = i64::from(occ.series.row.match_days_late).min(half_cycle);

        let due = occ.effective_due();
        let mut end = due + chrono::Duration::days(late);
        let derived = occurrence::derived_state(
            occ.row.status,
            occ.row.due_on,
            occ.row.snoozed_until,
            occ.series.row.notify_days_before,
            occ.series.row.overdue_grace_days,
            self.clock.today,
        );
        if derived == DerivedState::Overdue {
            end = end.max(self.clock.today);
        }
        Window {
            start: due - chrono::Duration::days(early),
            end,
        }
    }

    fn within_window(&self, occ: &Occ, entry: &EntryView) -> bool {
        self.window_for(occ).contains(entry.date)
    }

    /// `date_score`: 0.20 on the due date, decaying linearly to 0.05 at the window edge.
    fn date_score(&self, occ: &Occ, date: NaiveDate) -> Decimal {
        let window = self.window_for(occ);
        let span = window.span().max(1);
        let distance = (date - occ.effective_due()).num_days().abs();
        let fraction = Decimal::from(distance.min(span)) / Decimal::from(span);
        money::round(Decimal::new(20, 2) - fraction * Decimal::new(15, 2), 4)
    }

    /// `before_first_cycle?`: more than one cycle before the series' first cycle is a payment from
    /// before the bill existed in this app.
    fn before_first_cycle(
        &self,
        row: &RecurringTransaction,
        entry: &EntryView,
        earliest: Option<NaiveDate>,
    ) -> bool {
        let Some(earliest) = earliest else {
            return false;
        };
        let cycle_days = self.series.get(&row.id).map_or(365, |info| info.cycle_days);
        entry.date < earliest - chrono::Duration::days(cycle_days)
    }
}

/// `amount_score`: an exact amount scores 0.30; within tolerance it decays from 0.25 to 0.15 with
/// distance from expected; outside tolerance the candidate dies (`None`).
fn amount_score(row: &RecurringTransaction, expected: Decimal, actual: Decimal) -> Option<Decimal> {
    if (actual - expected).abs() < Decimal::new(1, 2) {
        return Some(Decimal::new(30, 2));
    }
    let tolerance = series::effective_amount_tolerance_pct(row);
    let band = expected.abs() * (tolerance / Decimal::from(100));
    let distance = (actual - expected).abs();
    if band.is_zero() || distance > band {
        return None;
    }
    Some(money::round(
        Decimal::new(25, 2) - (distance / band) * Decimal::new(10, 2),
        4,
    ))
}

/// `nearest_candidate`: the occurrence whose due date is nearest the payment; ties go to an open one.
fn nearest_candidate(group: &[Candidate]) -> Candidate {
    group
        .iter()
        .min_by_key(|candidate| {
            (
                (candidate.entry.date - candidate.occ.effective_due())
                    .num_days()
                    .abs(),
                u8::from(candidate.occ.paid()),
            )
        })
        .cloned()
        .unwrap_or_else(|| group[0].clone())
}

/// `tier_for`: exact when the score clears the exact tier, the payment is settled and the match is
/// unambiguous; high otherwise, unless the bill is income (income never reaches the review queue).
fn tier_for(candidate: &Candidate, ordered: &[Candidate]) -> Option<Tier> {
    if candidate.confidence >= EXACT_TIER
        && !candidate.entry.pending
        && unambiguous(candidate, ordered)
    {
        Some(Tier::Exact)
    } else if candidate.confidence >= HIGH_TIER
        && candidate.occ.series.row.bill_type != BillType::Income
    {
        Some(Tier::High)
    } else {
        None
    }
}

/// `unambiguous?`: the entry does not score nearly as well against another occurrence.
fn unambiguous(candidate: &Candidate, ordered: &[Candidate]) -> bool {
    let runner_up = ordered.iter().find(|other| {
        other.entry.row.id == candidate.entry.row.id && other.occ.id() != candidate.occ.id()
    });
    let Some(runner_up) = runner_up else {
        return true;
    };
    if candidate.reference_matched() != runner_up.reference_matched() {
        return candidate.reference_matched();
    }
    if candidate.reference_matched() {
        // Two bills that match by the same reference are told apart by how well the payment fits.
        return candidate.signals.reference_fit() - runner_up.signals.reference_fit()
            >= AMBIGUITY_MARGIN;
    }
    candidate.confidence - runner_up.confidence >= AMBIGUITY_MARGIN
}

/// Ruby's `present?` on a stored JSON value.
fn json_present(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(_)) => true,
    }
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

/// `refresh_close_state!` (Sure's `Allocator`): closes an open occurrence that now qualifies,
/// reopens an auto-closed one that no longer does. User-closed occurrences never auto-reopen.
///
/// Mirrors the allocator's private copy; the allocator owns the public one.
async fn refresh_close_state(
    conn: &mut PgConnection,
    occurrence_id: Uuid,
    series: &RecurringTransaction,
    clock: Clock,
) -> Result<(), MatcherError> {
    let occurrence = occurrence::reload(conn, occurrence_id).await?;
    if occurrence.status == OccurrenceStatus::Scheduled {
        if close_worthy(conn, &occurrence, series).await? {
            occurrence::close_in(
                conn,
                &occurrence,
                series,
                OccurrenceStatus::Paid,
                "auto",
                clock,
            )
            .await?;
        }
    } else if occurrence.status == OccurrenceStatus::Paid
        && occurrence.closed_source.as_deref() == Some("auto")
        && !close_worthy(conn, &occurrence, series).await?
    {
        occurrence::reopen_in(conn, occurrence.id, clock).await?;
    }
    Ok(())
}

/// `close_worthy?`: whether the confirmed payments settle the occurrence. Mirrors the allocator's.
async fn close_worthy(
    conn: &mut PgConnection,
    occurrence: &RecurringOccurrence,
    series: &RecurringTransaction,
) -> Result<bool, MatcherError> {
    let expected = occurrence::resolve_expected_amount(conn, occurrence, series).await?;
    if expected <= Decimal::ZERO {
        return Ok(false);
    }
    let confirmed = occurrence::confirmed_allocations(conn, occurrence.id).await?;
    let Some(first) = confirmed.first() else {
        return Ok(false);
    };
    // Identified by the series' bank reference: that is the cycle's payment, under- or overpaid.
    if confirmed
        .iter()
        .any(|allocation| json_present(allocation.match_signals.get("reference")))
    {
        return Ok(true);
    }
    if confirmed.len() == 1 {
        let tolerance =
            expected * (series::effective_amount_tolerance_pct(series) / Decimal::from(100));
        if (first.allocated_amount - expected).abs() <= tolerance {
            return Ok(true);
        }
    }
    let total: Decimal = confirmed
        .iter()
        .map(|allocation| allocation.allocated_amount)
        .sum();
    Ok(total >= expected - CLOSE_EPSILON)
}
