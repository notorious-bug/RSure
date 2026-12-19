//! Sure's class-level side of `RecurringTransaction`: the lookups that decide whether an entry
//! already belongs to a series, the variance band, the transfer-day rules and the identity keys
//! that make creation idempotent.
//!
//! Pure over rows that the caller loaded. The SQL that gathers those rows (family, account and
//! status filters, `identify_patterns_for`, `cleanup_stale_for`) is the write path and is ported
//! with the Identifier and the Cleaner.

use std::collections::{BTreeSet, HashSet};

use chrono::{Datelike, Months, NaiveDate, NaiveDateTime};
use kernel::db::Db;
use kernel::models::{
    AmountStrategy, BillType, EndMode, PriceChangeSource, RecurrenceRule as Row,
    RecurringOccurrence, RecurringPriceChange, RecurringStatus, RecurringTransaction,
    WeekendAdjust,
};
use rust_decimal::Decimal;
use sqlx::PgConnection;
use thiserror::Error;
use uuid::Uuid;

use super::declared_bill::{insert_rules, insert_series};
use super::occurrence::{self, SeriesAmount};
use super::occurrence_generator::{
    Clock, GenerateError, after_create, after_schedule_change, schedule_shape_changed,
};
use super::recurrence_rule::RecurrenceRule;
use super::schedule::{DAY_MATCH_TOLERANCE, Schedule, ScheduleError, ScheduleSpec};
use super::series::{
    FieldError, Linked, Links, derive_transfer_bill_type, known_names, normalize_name,
    note_carries_reference, preserve_detected_name, reference_effective, reference_only,
    sync_transfer_dedup_scope, transfer_day_changing, validate,
};

/// `AMOUNT_VARIANCE_RATIO`: a candidate amount may double or halve the anchor and still be the same
/// fluctuating payment.
pub const AMOUNT_VARIANCE_RATIO: i64 = 2;

/// `amount_within_variance_band?`: inside the signed band around the anchor. A zero anchor only
/// matches zero, and a sign flip never matches.
pub fn amount_within_variance_band(candidate: Decimal, anchor: Decimal, ratio: Decimal) -> bool {
    if anchor.is_zero() {
        return candidate == anchor;
    }
    let half = anchor / ratio;
    let double = anchor * ratio;
    let (low, high) = if half <= double {
        (half, double)
    } else {
        (double, half)
    };
    candidate >= low && candidate <= high
}

/// [`amount_within_variance_band`] with Sure's ratio.
pub fn amount_in_default_band(candidate: Decimal, anchor: Decimal) -> bool {
    amount_within_variance_band(candidate, anchor, Decimal::from(AMOUNT_VARIANCE_RATIO))
}

/// `variance_band`: min, max and average of the observed amounts of one payment pattern, as
/// `create_from_transaction` records them. `None` when nothing matched.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VarianceBand {
    pub min: Decimal,
    pub max: Decimal,
    pub avg: Decimal,
}

/// The band `create_from_transaction` records from matching amounts. One sample is a fixed amount:
/// min, max and average all equal it.
pub fn variance_band(amounts: &[Decimal]) -> Option<VarianceBand> {
    let (&first, rest) = amounts.split_first()?;
    let (min, max) = rest.iter().fold((first, first), |(low, high), &amount| {
        (low.min(amount), high.max(amount))
    });
    let count = Decimal::from(amounts.len() as i64);
    let sum: Decimal = amounts.iter().sum();
    Some(VarianceBand {
        min,
        max,
        avg: sum / count,
    })
}

/// `bill_type: amount.negative? ? "income" : "bill"`.
pub fn bill_type_for_amount(amount: Decimal) -> BillType {
    if amount < Decimal::ZERO {
        BillType::Income
    } else {
        BillType::Bill
    }
}

/// `dedup_scope` for an amount: BigDecimal's `to_s("F")`, which keeps one decimal digit at least.
pub fn dedup_amount_key(amount: Decimal) -> String {
    let text = amount.normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// `calculate_next_expected_date_from_today`: the next date on the day-of-month schedule after
/// `today`, this month first. Sure's legacy shim, so a day-31 bill lands on March 31 from February.
pub fn next_expected_date_from_today(
    expected_day: i32,
    today: NaiveDate,
) -> Result<Option<NaiveDate>, super::schedule::ScheduleError> {
    day_schedule(expected_day)?.next_occurrence_from_today(today)
}

/// `calculate_next_expected_date_for`: the next date on the day-of-month schedule after `from`.
pub fn next_expected_date_after(
    from: NaiveDate,
    expected_day: i32,
) -> Result<Option<NaiveDate>, super::schedule::ScheduleError> {
    day_schedule(expected_day)?.next_occurrence_after(from)
}

fn day_schedule(expected_day: i32) -> Result<Schedule, super::schedule::ScheduleError> {
    Schedule::new(ScheduleSpec {
        expected_day_of_month: Some(expected_day),
        rules: Vec::new(),
        anchor_date: None,
        weekend_adjust: kernel::models::WeekendAdjust::None,
        end_mode: kernel::models::EndMode::Never,
        end_on: None,
        end_after_count: None,
    })
}

/// The entry a covering check is asked about, as the caller loaded it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntryView<'a> {
    pub id: Uuid,
    pub family_id: Uuid,
    pub account_id: Uuid,
    pub currency: &'a str,
    pub amount: Decimal,
    pub name: &'a str,
    pub notes: Option<&'a str>,
    /// The entry is one leg of a transfer. Identity never covers a transfer leg.
    pub is_transfer: bool,
    pub merchant_id: Option<Uuid>,
    pub merchant_name: Option<&'a str>,
}

/// `RecurringTransaction.covering(entry)`: the series an entry already belongs to, if any.
///
/// `allocated` is the series of a confirmed allocation on this entry, found by the caller's query;
/// it wins whatever the identity. `candidates` are the family's series; the function applies the
/// family, status, currency, account, destination and rejection filters that Sure applies in SQL,
/// so passing a wider set is safe.
pub fn covering<'a>(
    candidates: &'a [RecurringTransaction],
    entry: &EntryView<'_>,
    rejected: &[Uuid],
    allocated: Option<&'a RecurringTransaction>,
) -> Option<&'a RecurringTransaction> {
    if let Some(series) = allocated.filter(|series| in_scope(series, entry.family_id)) {
        return Some(series);
    }
    if entry.is_transfer {
        return None;
    }

    let names: BTreeSet<String> = [Some(entry.name), entry.merchant_name]
        .into_iter()
        .flatten()
        .filter(|name| !name.trim().is_empty())
        .map(normalize_name)
        .collect();

    let mut eligible: Vec<&RecurringTransaction> = candidates
        .iter()
        .filter(|series| {
            in_scope(series, entry.family_id)
                && series.currency == entry.currency
                && series
                    .account_id
                    .is_none_or(|account| account == entry.account_id)
                && series.destination_account_id.is_none()
                && !rejected.contains(&series.id)
        })
        .collect();
    eligible.sort_by_key(|series| series.created_at);

    eligible
        .into_iter()
        .find(|series| covers(series, entry, &names))
}

fn in_scope(series: &RecurringTransaction, family_id: Uuid) -> bool {
    series.family_id == family_id && series.status != RecurringStatus::Ended
}

/// The per-series test of [`covering`], in Sure's order.
fn covers(series: &RecurringTransaction, entry: &EntryView<'_>, names: &BTreeSet<String>) -> bool {
    let same_sign = (series.amount > Decimal::ZERO) == (entry.amount > Decimal::ZERO);

    // A reference-only bill is identified by the note alone, whatever the amount, but never across
    // signs: a refund is not its payment.
    if reference_only(series) {
        return same_sign && note_carries_reference(series, entry.notes);
    }

    // Any bill's reference in the note identifies its payment too, unless the bill is bound to a
    // different merchant than the payment's.
    let other_merchant = match (series.merchant_id, entry.merchant_id) {
        (Some(bound), Some(paid)) => bound != paid,
        _ => false,
    };
    if same_sign
        && reference_effective(series)
        && note_carries_reference(series, entry.notes)
        && !other_merchant
    {
        return true;
    }

    if !amount_in_default_band(entry.amount, series.amount) {
        return false;
    }

    match series.merchant_id {
        Some(bound) => entry.merchant_id == Some(bound),
        None => known_names(series)
            .iter()
            .any(|known| names.contains(known)),
    }
}

/// The identity a series is keyed by, as `identity_taken_by` builds it from a transaction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Identity<'a> {
    pub family_id: Uuid,
    pub account_id: Uuid,
    pub amount: Decimal,
    pub currency: &'a str,
    pub merchant_id: Option<Uuid>,
    /// The entry's name, used when the transaction has no merchant.
    pub name: &'a str,
}

/// `identity_taken_by`: the row `create_from_transaction` would collide with, whatever its status.
/// Merchant when the transaction has one, else the entry's name; the amount is the dedup scope.
pub fn identity_taken_by<'a>(
    candidates: &'a [RecurringTransaction],
    identity: &Identity<'_>,
) -> Option<&'a RecurringTransaction> {
    let scope = dedup_amount_key(identity.amount);
    candidates.iter().find(|series| {
        series.family_id == identity.family_id
            && series.account_id == Some(identity.account_id)
            && series.destination_account_id.is_none()
            && series.amount == identity.amount
            && series.currency == identity.currency
            && series.dedup_scope == scope
            && match identity.merchant_id {
                Some(merchant) => series.merchant_id == Some(merchant),
                None => {
                    series.merchant_id.is_none() && series.name.as_deref() == Some(identity.name)
                }
            }
    })
}

/// `transfer_day_not_taken`: no other series between the same accounts, for the same amount and
/// currency, sits on this series' day.
pub fn transfer_day_taken(series: &RecurringTransaction, others: &[RecurringTransaction]) -> bool {
    others.iter().any(|other| {
        other.id != series.id
            && other.family_id == series.family_id
            && other.account_id == series.account_id
            && other.destination_account_id == series.destination_account_id
            && other.amount == series.amount
            && other.currency == series.currency
            && other.expected_day_of_month == series.expected_day_of_month
    })
}

/// `transfer_day_distance`: days between `date` and the series' nearest monthly occurrence, looking
/// at the neighbouring months too (a day-31 series' April 30 is one day from May 1).
pub fn transfer_day_distance(expected_day: i32, date: NaiveDate) -> i64 {
    let month_start = date.with_day(1).unwrap_or(date);
    [-1i32, 0, 1]
        .into_iter()
        .filter_map(|offset| {
            let shifted = if offset < 0 {
                month_start.checked_sub_months(chrono::Months::new(offset.unsigned_abs()))
            } else {
                month_start.checked_add_months(chrono::Months::new(offset.unsigned_abs()))
            }?;
            let last_day = days_in_month(shifted);
            let scheduled = expected_day.min(last_day);
            let scheduled_date = shifted.with_day(u32::try_from(scheduled).ok()?)?;
            Some((date - scheduled_date).num_days().abs())
        })
        .min()
        .unwrap_or(i64::MAX)
}

/// `transfer_day_rank`: nearest occurrence first, then an exact day over a clamped one, then id.
pub fn transfer_day_rank(expected_day: i32, id: Uuid, date: NaiveDate) -> (i64, u8, Uuid) {
    let exact = if expected_day == date.day() as i32 {
        0
    } else {
        1
    };
    (transfer_day_distance(expected_day, date), exact, id)
}

/// The series of `candidates` a transfer dated `date` belongs to: same accounts, amount and
/// currency, and `date` on the series' schedule. The closest day wins.
pub fn transfer_series_for(
    candidates: &[RecurringTransaction],
    date: NaiveDate,
    matches: impl Fn(&RecurringTransaction, NaiveDate) -> bool,
) -> Option<&RecurringTransaction> {
    candidates
        .iter()
        .filter(|series| matches(series, date))
        .min_by_key(|series| transfer_day_rank(series.expected_day_of_month, series.id, date))
}

fn days_in_month(date: NaiveDate) -> i32 {
    let (year, month) = (date.year(), date.month());
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    next.and_then(|first| first.pred_opt())
        .map_or(28, |last| last.day() as i32)
}

/// `Transfer` candidate filter used by `transfer_series_for`: the series' schedule matches the date.
/// The caller supplies `schedule_matches` so the schedule stays the one place date rules live.
pub fn transfer_candidate(
    series: &RecurringTransaction,
    schedule: &Schedule,
    date: NaiveDate,
) -> bool {
    schedule.matches_day(date).unwrap_or(false) && series.status != RecurringStatus::Ended
}

// ---------------------------------------------------------------------------------------------
// Write path: Sure's create and save with their callbacks, destroy, the status and occurrence
// writes, and the class-level creators. Every statement is scoped by the series' own id, and
// the family is read from the row, never from the request.
// ---------------------------------------------------------------------------------------------

/// Why a write was refused.
#[derive(Debug, Error)]
pub enum SeriesError {
    /// Sure's `valid?` returned false. Every failed check, in Sure's order.
    #[error("the recurring transaction is invalid: {0:?}")]
    Invalid(Vec<FieldError>),
    /// A unique index refused the row (`ActiveRecord::RecordNotUnique`).
    #[error("a recurring transaction with this identity already exists")]
    RecordNotUnique,
    /// The row or the transfer the call names does not exist.
    #[error("the record does not exist")]
    NotFound,
    /// A transfer's legs are missing (`ArgumentError` in Sure).
    #[error("transfer is missing one of its entries")]
    MissingEntries,
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
    #[error(transparent)]
    Generate(#[from] GenerateError),
    #[error(transparent)]
    Sql(sqlx::Error),
}

impl From<sqlx::Error> for SeriesError {
    fn from(error: sqlx::Error) -> Self {
        match &error {
            sqlx::Error::Database(database) if database.is_unique_violation() => {
                Self::RecordNotUnique
            }
            _ => Self::Sql(error),
        }
    }
}

/// A series row as Sure's `RecurringTransaction.new` leaves it, before the caller sets its fields.
fn blank_series(family_id: Uuid, today: NaiveDate, now: NaiveDateTime) -> RecurringTransaction {
    RecurringTransaction {
        id: Uuid::new_v4(),
        account_id: None,
        amount: Decimal::ZERO,
        amount_strategy: AmountStrategy::Fixed,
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
        expected_day_of_month: today.day() as i32,
        family_id,
        holiday_calendar: None,
        last_occurrence_date: today,
        manual: false,
        match_days_early: 2,
        match_days_late: 7,
        matcher_hints: serde_json::json!({}),
        merchant_id: None,
        name: None,
        next_expected_date: today,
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

/// Reads one series row.
pub async fn load(db: &Db, id: Uuid) -> sqlx::Result<Option<RecurringTransaction>> {
    sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Reads a series' rules in `position` order.
pub async fn load_rules(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Vec<Row>> {
    sqlx::query_as(
        "SELECT * FROM recurrence_rules WHERE recurring_transaction_id = $1 ORDER BY position",
    )
    .bind(id)
    .fetch_all(conn)
    .await
}

/// The family and any other facts a linked foreign key contributes to validation.
const CATEGORY_FAMILY_SQL: &str = "SELECT family_id FROM categories WHERE id = $1";
const ACCOUNT_FAMILY_SQL: &str = "SELECT family_id FROM accounts WHERE id = $1";

async fn linked(
    conn: &mut PgConnection,
    sql: &'static str,
    id: Option<Uuid>,
) -> sqlx::Result<Option<Linked>> {
    let Some(id) = id else {
        return Ok(None);
    };
    let family: Option<Uuid> = sqlx::query_scalar(sql)
        .bind(id)
        .fetch_optional(conn)
        .await?;
    Ok(Some(family.map_or(Linked::Missing, |family_id| {
        Linked::Found { family_id }
    })))
}

/// What the three foreign keys of `row` point at, as validation reads them.
pub async fn load_links(
    conn: &mut PgConnection,
    row: &RecurringTransaction,
) -> sqlx::Result<Links> {
    Ok(Links {
        category: linked(&mut *conn, CATEGORY_FAMILY_SQL, row.category_id).await?,
        account: linked(&mut *conn, ACCOUNT_FAMILY_SQL, row.account_id).await?,
        destination: linked(&mut *conn, ACCOUNT_FAMILY_SQL, row.destination_account_id).await?,
    })
}

/// Sure's `validate`, plus a rule check: every rule must itself be valid.
fn validation_errors(row: &RecurringTransaction, links: &Links, rules: &[Row]) -> Vec<FieldError> {
    let intervals: Vec<i32> = rules.iter().map(|rule| rule.interval).collect();
    let mut errors = validate(row, links, &intervals);
    if rules
        .iter()
        .any(|rule| !RecurrenceRule::from_row(rule).validate().is_empty())
    {
        errors.push(FieldError {
            field: "recurrence_rules",
            kind: "invalid",
        });
    }
    errors
}

/// Sure's `transfer_day_not_taken`: no other series between the same accounts, for the same
/// amount and currency, already sits on this day.
async fn transfer_day_taken_in_db(
    conn: &mut PgConnection,
    row: &RecurringTransaction,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM recurring_transactions \
           WHERE family_id = $1 AND account_id IS NOT DISTINCT FROM $2 \
             AND destination_account_id IS NOT DISTINCT FROM $3 AND amount = $4 \
             AND currency = $5 AND expected_day_of_month = $6 AND id <> $7)",
    )
    .bind(row.family_id)
    .bind(row.account_id)
    .bind(row.destination_account_id)
    .bind(row.amount)
    .bind(&row.currency)
    .bind(row.expected_day_of_month)
    .bind(row.id)
    .fetch_one(conn)
    .await
}

/// Writes every mutable column of a series row, as Sure's `update!` does.
async fn update_row(conn: &mut PgConnection, row: &RecurringTransaction) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE recurring_transactions SET \
            account_id = $2, amount = $3, amount_strategy = $4, amount_tolerance_pct = $5, \
            anchor_date = $6, autopay = $7, bill_type = $8, cancelled_on = $9, category_id = $10, \
            currency = $11, dedup_scope = $12, destination_account_id = $13, end_after_count = $14, \
            end_mode = $15, end_on = $16, expected_amount_avg = $17, expected_amount_max = $18, \
            expected_amount_min = $19, expected_day_of_month = $20, holiday_calendar = $21, \
            last_occurrence_date = $22, manual = $23, match_days_early = $24, \
            match_days_late = $25, matcher_hints = $26, merchant_id = $27, name = $28, \
            next_expected_date = $29, notes = $30, notify_days_before = $31, \
            occurrence_count = $32, overdue_grace_days = $33, payment_url = $34, \
            renews_on = $35, replaced_by_id = $36, status = $37, trial_ends_on = $38, \
            upcoming_window_days = $39, updated_at = $40, weekend_adjust = $41, \
            declared_on = $42 \
         WHERE id = $1",
    )
    .bind(row.id)
    .bind(row.account_id)
    .bind(row.amount)
    .bind(row.amount_strategy)
    .bind(row.amount_tolerance_pct)
    .bind(row.anchor_date)
    .bind(row.autopay)
    .bind(row.bill_type)
    .bind(row.cancelled_on)
    .bind(row.category_id)
    .bind(&row.currency)
    .bind(&row.dedup_scope)
    .bind(row.destination_account_id)
    .bind(row.end_after_count)
    .bind(row.end_mode)
    .bind(row.end_on)
    .bind(row.expected_amount_avg)
    .bind(row.expected_amount_max)
    .bind(row.expected_amount_min)
    .bind(row.expected_day_of_month)
    .bind(&row.holiday_calendar)
    .bind(row.last_occurrence_date)
    .bind(row.manual)
    .bind(row.match_days_early)
    .bind(row.match_days_late)
    .bind(&row.matcher_hints)
    .bind(row.merchant_id)
    .bind(&row.name)
    .bind(row.next_expected_date)
    .bind(&row.notes)
    .bind(row.notify_days_before)
    .bind(row.occurrence_count)
    .bind(row.overdue_grace_days)
    .bind(&row.payment_url)
    .bind(row.renews_on)
    .bind(row.replaced_by_id)
    .bind(row.status)
    .bind(row.trial_ends_on)
    .bind(row.upcoming_window_days)
    .bind(row.updated_at)
    .bind(row.weekend_adjust)
    .bind(row.declared_on)
    .execute(conn)
    .await?;
    Ok(())
}

/// Sure's `create!` followed by `after_commit :generate_occurrences`. Validates, inserts the series
/// and its rules in one transaction, then materialises the first occurrences. `row` may be changed
/// on the way (transfer type), so the caller reads it back.
pub async fn create(
    db: &Db,
    clock: Clock,
    row: &mut RecurringTransaction,
    rules: &[Row],
) -> Result<(), SeriesError> {
    derive_transfer_bill_type(row);
    let errors = {
        let mut conn = db.acquire().await?;
        let links = load_links(&mut conn, row).await?;
        validation_errors(row, &links, rules)
    };
    if !errors.is_empty() {
        return Err(SeriesError::Invalid(errors));
    }

    record_declaration_day(row, clock);
    let mut tx = db.begin().await?;
    insert_series(&mut tx, row).await?;
    insert_rules(&mut tx, rules).await?;
    tx.commit().await?;

    // Queued ahead of generation, so a generation failure still leaves the history to come.
    reconstruct_history_on_declaration(db, row, clock).await;
    let mut conn = db.acquire().await?;
    after_create(&mut conn, row, rules, clock).await?;
    Ok(())
}

/// Sure's `save!` with its callbacks, given the series as it was stored and as it now reads.
///
/// `rules` is `Some` when the save replaces the rules (a frequency preset rewrote them, or the
/// caller built new ones). Validations run before anything is written. A price change is recorded
/// inside the transaction, and the after-commit work runs once the rows are durable.
///
/// The activation hook lives in `activate`, not here, because it needs the pipeline and must run
/// after the commit.
pub async fn save(
    db: &Db,
    clock: Clock,
    previous: &RecurringTransaction,
    row: &mut RecurringTransaction,
    rules: Option<&[Row]>,
) -> Result<(), SeriesError> {
    derive_transfer_bill_type(row);
    let mut conn = db.acquire().await?;
    let stored_rules;
    let current_rules: &[Row] = match rules {
        Some(rules) => rules,
        None => {
            stored_rules = load_rules(&mut conn, row.id).await?;
            &stored_rules
        }
    };
    let links = load_links(&mut conn, row).await?;
    let mut errors = validation_errors(row, &links, current_rules);
    let day_changing = transfer_day_changing(previous, row);
    if day_changing && transfer_day_taken_in_db(&mut conn, row).await? {
        errors.push(FieldError {
            field: "expected_day_of_month",
            kind: "taken",
        });
    }
    if !errors.is_empty() {
        return Err(SeriesError::Invalid(errors));
    }

    // before_save: a rename keeps the old name for the detector, and a moving transfer re-keys.
    if row.name != previous.name {
        preserve_detected_name(row, previous.name.as_deref());
    }
    if day_changing {
        sync_transfer_dedup_scope(row);
    }
    row.updated_at = clock.now;

    let amount_changed = row.amount != previous.amount;
    let mut tx = db.begin().await?;
    update_row(&mut tx, row).await?;
    if let Some(rules) = rules {
        sqlx::query("DELETE FROM recurrence_rules WHERE recurring_transaction_id = $1")
            .bind(row.id)
            .execute(&mut *tx)
            .await?;
        insert_rules(&mut tx, rules).await?;
    }
    if amount_changed {
        record_price_change(&mut tx, previous, row, clock).await?;
    }
    tx.commit().await?;

    // after_commit, in Sure's order: regenerate the future, then pin what is already due.
    if schedule_shape_changed(previous, row, rules.is_some()) {
        let stored = load_rules(&mut conn, row.id).await?;
        after_schedule_change(&mut conn, previous, row, &stored, clock).await?;
    }
    if amount_changed {
        pin_amount_on_dates_already_due(&mut conn, row, previous.amount, clock).await?;
    }
    Ok(())
}

/// Sure's `update!(attributes)`: applies `change` to the stored row and saves it with its callbacks.
pub async fn update(
    db: &Db,
    clock: Clock,
    id: Uuid,
    change: impl FnOnce(&mut RecurringTransaction),
) -> Result<RecurringTransaction, SeriesError> {
    let previous = load(db, id).await?.ok_or(SeriesError::NotFound)?;
    let mut row = previous.clone();
    change(&mut row);
    save(db, clock, &previous, &mut row, None).await?;
    Ok(row)
}

/// Sure's `mark_inactive!`.
pub async fn mark_inactive(
    db: &Db,
    clock: Clock,
    id: Uuid,
) -> Result<RecurringTransaction, SeriesError> {
    update(db, clock, id, |row| row.status = RecurringStatus::Inactive).await
}

/// Sure's `mark_active!`.
pub async fn mark_active(
    db: &Db,
    clock: Clock,
    id: Uuid,
) -> Result<RecurringTransaction, SeriesError> {
    update(db, clock, id, |row| row.status = RecurringStatus::Active).await
}

/// Sure's `activated_from_suggestion?` path: makes a series active and, when it was a suggestion,
/// rebuilds its history. Resuming a paused series reconstructs nothing.
pub async fn activate(
    db: &Db,
    clock: Clock,
    id: Uuid,
) -> Result<RecurringTransaction, SeriesError> {
    let previous = load(db, id).await?.ok_or(SeriesError::NotFound)?;
    let row = update(db, clock, id, |row| row.status = RecurringStatus::Active).await?;
    if previous.status == RecurringStatus::Suggested {
        reconstruct_history_on_activation(db, row.family_id, id, clock).await;
    } else if previous.status == RecurringStatus::Inactive && row.declared_on.is_some() {
        // A declared bill paused before its history job ran was skipped by the job; resuming
        // queues it again. The backfill is re-runnable.
        reconstruct_history_on_declaration(db, &row, clock).await;
    }
    Ok(row)
}

/// Sure's `reconstruct_history_on_activation`. A busy family lock, or a failed rebuild, queues the
/// work for `BackfillRecurringHistoryJob` instead of dropping it. The activation stands either way,
/// so failures are logged here rather than returned.
pub async fn reconstruct_history_on_activation(
    db: &Db,
    family_id: Uuid,
    series_id: Uuid,
    clock: Clock,
) {
    let disabled: Result<Option<bool>, sqlx::Error> =
        sqlx::query_scalar("SELECT recurring_transactions_disabled FROM families WHERE id = $1")
            .bind(family_id)
            .fetch_optional(db)
            .await;
    match disabled {
        Ok(Some(false)) | Ok(None) => {}
        Ok(Some(true)) => return,
        Err(error) => {
            tracing::error!(%error, %series_id, "reading the family's recurring switch failed");
        }
    }

    match super::pipeline::reconstruct_history(db, family_id, series_id, clock).await {
        Ok(true) => return,
        Ok(false) => {}
        Err(error) => {
            tracing::error!(%error, %series_id, "reconstructing a recurring history failed");
        }
    }
    let queued = kernel::jobs::enqueue(
        db,
        super::jobs::BACKFILL_RECURRING_HISTORY_JOB,
        &serde_json::json!({ "series_id": series_id, "as_of": clock.today.to_string() }),
    )
    .await;
    if let Err(error) = queued {
        tracing::error!(%error, %series_id, "queueing the recurring history backfill failed");
    }
}

/// `before_create :record_declaration_day`: a bill created already active is a declaration, and
/// `declared_on` lets every backfill prune what the schedule placed before the bill existed. A
/// confirmed detection is not a declaration: its past was observed.
pub fn record_declaration_day(row: &mut RecurringTransaction, clock: Clock) {
    if row.status == RecurringStatus::Active && row.declared_on.is_none() {
        row.declared_on = Some(clock.today);
    }
}

/// `reconstruct_history_on_declaration`: always through the job, as of the declaration day. If the
/// queue fails the history is rebuilt in the request instead.
pub async fn reconstruct_history_on_declaration(db: &Db, row: &RecurringTransaction, clock: Clock) {
    if row.status != RecurringStatus::Active {
        return;
    }
    let queued = kernel::jobs::enqueue(
        db,
        super::jobs::BACKFILL_RECURRING_HISTORY_JOB,
        &serde_json::json!({ "series_id": row.id, "as_of": clock.today.to_string() }),
    )
    .await;
    if let Err(error) = queued {
        tracing::error!(%error, series_id = %row.id, "queueing the recurring history backfill failed");
        if let Err(error) =
            super::pipeline::reconstruct_history(db, row.family_id, row.id, clock).await
        {
            tracing::error!(%error, series_id = %row.id, "reconstructing a declared history failed");
        }
    }
}

/// Sure's `record_occurrence!`: the next date comes from the schedule after the payment's date.
pub async fn record_occurrence(
    db: &Db,
    clock: Clock,
    id: Uuid,
    transaction_date: NaiveDate,
    amount: Option<Decimal>,
) -> Result<RecurringTransaction, SeriesError> {
    let previous = load(db, id).await?.ok_or(SeriesError::NotFound)?;
    let mut conn = db.acquire().await?;
    let rules = load_rules(&mut conn, id).await?;
    drop(conn);
    let schedule = Schedule::from_row(&previous, &rules)?;
    let next = schedule
        .next_occurrence_after(transaction_date)?
        .unwrap_or(previous.next_expected_date);

    let mut row = previous.clone();
    super::series::record_occurrence(&mut row, next, transaction_date, amount);
    save(db, clock, &previous, &mut row, None).await?;
    Ok(row)
}

/// Sure's `destroy`: the occurrences (with their allocations), rejections, price changes and rules
/// go with the series. Returns false when no such series exists.
pub async fn destroy(db: &Db, id: Uuid) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    sqlx::query(
        "DELETE FROM recurring_allocations WHERE recurring_occurrence_id IN \
           (SELECT id FROM recurring_occurrences WHERE recurring_transaction_id = $1)",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    for sql in [
        "DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1",
        "DELETE FROM recurring_match_rejections WHERE recurring_transaction_id = $1",
        "DELETE FROM recurring_price_changes WHERE recurring_transaction_id = $1",
        "DELETE FROM recurrence_rules WHERE recurring_transaction_id = $1",
    ] {
        sqlx::query(sql).bind(id).execute(&mut *tx).await?;
    }
    let deleted = sqlx::query("DELETE FROM recurring_transactions WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    tx.commit().await?;
    Ok(deleted > 0)
}

/// Sure's `after_update :record_price_change`, run inside the save. An edit is a price change from
/// today. A second edit the same day moves that day's change, and an edit back to the earlier price
/// removes it. Suggestions, currency changes, and sign changes are not price changes.
async fn record_price_change(
    conn: &mut PgConnection,
    previous: &RecurringTransaction,
    row: &RecurringTransaction,
    clock: Clock,
) -> sqlx::Result<()> {
    let was = previous.amount;
    let now = row.amount;
    if row.status == RecurringStatus::Suggested
        || previous.status == RecurringStatus::Suggested
        || row.currency != previous.currency
        || was <= Decimal::ZERO
        || now <= Decimal::ZERO
    {
        return Ok(());
    }

    let latest: Option<Decimal> = sqlx::query_scalar(
        "SELECT new_amount FROM recurring_price_changes \
         WHERE recurring_transaction_id = $1 ORDER BY effective_on DESC LIMIT 1",
    )
    .bind(row.id)
    .fetch_optional(&mut *conn)
    .await?;
    if latest == Some(now) {
        return Ok(());
    }

    let today: Option<RecurringPriceChange> = sqlx::query_as(
        "SELECT * FROM recurring_price_changes \
         WHERE recurring_transaction_id = $1 AND effective_on = $2",
    )
    .bind(row.id)
    .bind(clock.today)
    .fetch_optional(&mut *conn)
    .await?;
    match today {
        None => {
            sqlx::query(
                "INSERT INTO recurring_price_changes \
                   (id, created_at, currency, effective_on, entry_id, new_amount, previous_amount, \
                    recurring_transaction_id, source, updated_at) \
                 VALUES ($1, $2, $3, $4, NULL, $5, $6, $7, $8, $2)",
            )
            .bind(Uuid::new_v4())
            .bind(clock.now)
            .bind(&row.currency)
            .bind(clock.today)
            .bind(now)
            .bind(was)
            .bind(row.id)
            .bind(PriceChangeSource::User)
            .execute(&mut *conn)
            .await?;
        }
        Some(change) if change.previous_amount == now => {
            sqlx::query("DELETE FROM recurring_price_changes WHERE id = $1")
                .bind(change.id)
                .execute(&mut *conn)
                .await?;
        }
        Some(change) => {
            sqlx::query(
                "UPDATE recurring_price_changes \
                 SET new_amount = $2, source = $3, entry_id = NULL, updated_at = $4 WHERE id = $1",
            )
            .bind(change.id)
            .bind(now)
            .bind(PriceChangeSource::User)
            .bind(clock.now)
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(())
}

/// Sure's `after_commit :pin_amount_on_dates_already_due`: open occurrences already due keep the
/// amount they claimed before the edit (`was`); later ones pick up the new price live.
async fn pin_amount_on_dates_already_due(
    conn: &mut PgConnection,
    row: &RecurringTransaction,
    was: Decimal,
    clock: Clock,
) -> sqlx::Result<()> {
    let due: Vec<RecurringOccurrence> = sqlx::query_as(
        "SELECT * FROM recurring_occurrences \
         WHERE recurring_transaction_id = $1 AND status = 'scheduled' \
           AND expected_amount IS NULL AND due_on <= $2 \
         ORDER BY due_on, id",
    )
    .bind(row.id)
    .bind(clock.today)
    .fetch_all(&mut *conn)
    .await?;

    for occurrence in due {
        let last_paid = match row.amount_strategy {
            AmountStrategy::Last => {
                last_paid_total_before(&mut *conn, row.id, occurrence.due_on).await?
            }
            AmountStrategy::Average | AmountStrategy::Fixed => None,
        };
        let pinned = occurrence::resolved_expected_amount(
            None,
            &SeriesAmount {
                amount: row.amount,
                strategy: row.amount_strategy,
                expected_amount_avg: row.expected_amount_avg,
            },
            Some(was),
            last_paid,
        );
        sqlx::query(
            "UPDATE recurring_occurrences SET expected_amount = $2, updated_at = $3 WHERE id = $1",
        )
        .bind(occurrence.id)
        .bind(pinned)
        .bind(clock.now)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Sure's `last_paid_total`: what the most recent paid cycle before `due_on` actually cost.
async fn last_paid_total_before(
    conn: &mut PgConnection,
    series_id: Uuid,
    due_on: NaiveDate,
) -> sqlx::Result<Option<Decimal>> {
    let previous: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM recurring_occurrences \
         WHERE recurring_transaction_id = $1 AND status = 'paid' AND due_on < $2 \
         ORDER BY due_on DESC LIMIT 1",
    )
    .bind(series_id)
    .bind(due_on)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(previous) = previous else {
        return Ok(None);
    };
    let total: Option<Decimal> = sqlx::query_scalar(
        "SELECT SUM(allocated_amount) FROM recurring_allocations \
         WHERE recurring_occurrence_id = $1 AND state = 'confirmed'",
    )
    .bind(previous)
    .fetch_one(&mut *conn)
    .await?;
    Ok(occurrence::last_paid_total(total))
}

// ---------------------------------------------------------------------------------------------
// Entries, transactions and transfers as the creators and covering checks read them.
// ---------------------------------------------------------------------------------------------

/// One entry with its transaction, merchant and the family of its account.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EntryRow {
    pub id: Uuid,
    pub account_id: Uuid,
    pub family_id: Uuid,
    pub amount: Decimal,
    pub currency: Option<String>,
    pub name: String,
    pub notes: Option<String>,
    pub date: Option<NaiveDate>,
    pub kind: Option<String>,
    pub category_id: Option<Uuid>,
    pub merchant_id: Option<Uuid>,
    pub merchant_name: Option<String>,
}

impl EntryRow {
    /// `Transaction#transfer?`: the kind of a transfer leg.
    fn is_transfer_leg(&self) -> bool {
        matches!(
            self.kind.as_deref(),
            Some("funds_movement" | "cc_payment" | "loan_payment" | "investment_contribution")
        )
    }
}

const ENTRY_BY_ID_SQL: &str = "SELECT e.id, e.account_id, a.family_id, e.amount, e.currency, e.name, \
     e.notes, e.date, t.kind, t.category_id, t.merchant_id, m.name AS merchant_name \
   FROM entries e \
   JOIN accounts a ON a.id = e.account_id \
   LEFT JOIN transactions t ON t.id = e.entryable_id AND e.entryable_type = 'Transaction' \
   LEFT JOIN merchants m ON m.id = t.merchant_id \
   WHERE e.id = $1";

const ENTRY_BY_TRANSACTION_SQL: &str = "SELECT e.id, e.account_id, a.family_id, e.amount, e.currency, e.name, \
     e.notes, e.date, t.kind, t.category_id, t.merchant_id, m.name AS merchant_name \
   FROM entries e \
   JOIN accounts a ON a.id = e.account_id \
   LEFT JOIN transactions t ON t.id = e.entryable_id AND e.entryable_type = 'Transaction' \
   LEFT JOIN merchants m ON m.id = t.merchant_id \
   WHERE e.entryable_id = $1 AND e.entryable_type = 'Transaction'";

/// The entry of one entry id.
pub async fn load_entry(db: &Db, entry_id: Uuid) -> sqlx::Result<Option<EntryRow>> {
    sqlx::query_as(ENTRY_BY_ID_SQL)
        .bind(entry_id)
        .fetch_optional(db)
        .await
}

/// The `Transaction` entry of one transaction id (`transaction.entry`).
pub async fn entry_of_transaction(db: &Db, transaction_id: Uuid) -> sqlx::Result<Option<EntryRow>> {
    sqlx::query_as(ENTRY_BY_TRANSACTION_SQL)
        .bind(transaction_id)
        .fetch_optional(db)
        .await
}

/// The series an entry already belongs to, read from the database and decided by [`covering`].
pub async fn covering_in_db(
    db: &Db,
    entry_id: Uuid,
) -> Result<Option<RecurringTransaction>, SeriesError> {
    let Some(entry) = load_entry(db, entry_id).await? else {
        return Ok(None);
    };
    let allocated: Option<RecurringTransaction> = sqlx::query_as(
        "SELECT rt.* FROM recurring_transactions rt \
           JOIN recurring_occurrences o ON o.recurring_transaction_id = rt.id \
           JOIN recurring_allocations al ON al.recurring_occurrence_id = o.id \
         WHERE rt.family_id = $1 AND rt.status <> 'ended' \
           AND al.state = 'confirmed' AND al.entry_id = $2 \
         LIMIT 1",
    )
    .bind(entry.family_id)
    .bind(entry_id)
    .fetch_optional(db)
    .await?;
    let rejected: Vec<Uuid> = sqlx::query_scalar(
        "SELECT recurring_transaction_id FROM recurring_match_rejections WHERE entry_id = $1",
    )
    .bind(entry_id)
    .fetch_all(db)
    .await?;
    let candidates: Vec<RecurringTransaction> = sqlx::query_as(
        "SELECT * FROM recurring_transactions WHERE family_id = $1 AND status <> 'ended'",
    )
    .bind(entry.family_id)
    .fetch_all(db)
    .await?;

    let currency = entry.currency.clone().unwrap_or_default();
    let view = EntryView {
        id: entry.id,
        family_id: entry.family_id,
        account_id: entry.account_id,
        currency: &currency,
        amount: entry.amount,
        name: &entry.name,
        notes: entry.notes.as_deref(),
        is_transfer: entry.is_transfer_leg(),
        merchant_id: entry.merchant_id,
        merchant_name: entry.merchant_name.as_deref(),
    };
    Ok(covering(&candidates, &view, &rejected, allocated.as_ref()).cloned())
}

/// The row `create_from_transaction` would collide with, read from the database.
pub async fn identity_taken_by_in_db(
    db: &Db,
    transaction_id: Uuid,
) -> sqlx::Result<Option<RecurringTransaction>> {
    let Some(entry) = entry_of_transaction(db, transaction_id).await? else {
        return Ok(None);
    };
    let currency = entry.currency.clone().unwrap_or_default();
    let scope = dedup_amount_key(entry.amount);
    let candidates: Vec<RecurringTransaction> = sqlx::query_as(
        "SELECT * FROM recurring_transactions \
         WHERE family_id = $1 AND account_id = $2 AND destination_account_id IS NULL \
           AND amount = $3 AND currency = $4 AND dedup_scope = $5",
    )
    .bind(entry.family_id)
    .bind(entry.account_id)
    .bind(entry.amount)
    .bind(&currency)
    .bind(&scope)
    .fetch_all(db)
    .await?;
    let identity = Identity {
        family_id: entry.family_id,
        account_id: entry.account_id,
        amount: entry.amount,
        currency: &currency,
        merchant_id: entry.merchant_id,
        name: &entry.name,
    };
    Ok(identity_taken_by(&candidates, &identity).cloned())
}

/// The recurring transfer a transfer already belongs to, read from the database and decided by
/// [`transfer_series_for`]. Each candidate's schedule decides whether it runs on the day.
pub async fn transfer_series_in_db(
    db: &Db,
    transfer_id: Uuid,
) -> sqlx::Result<Option<RecurringTransaction>> {
    let legs: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT outflow_transaction_id, inflow_transaction_id FROM transfers WHERE id = $1",
    )
    .bind(transfer_id)
    .fetch_optional(db)
    .await?;
    let Some((outflow_id, inflow_id)) = legs else {
        return Ok(None);
    };
    let (Some(outflow), Some(inflow)) = (
        entry_of_transaction(db, outflow_id).await?,
        entry_of_transaction(db, inflow_id).await?,
    ) else {
        return Ok(None);
    };
    let Some(date) = outflow.date else {
        return Ok(None);
    };
    let currency = outflow.currency.clone().unwrap_or_default();
    let candidates: Vec<RecurringTransaction> = sqlx::query_as(
        "SELECT * FROM recurring_transactions \
         WHERE family_id = $1 AND account_id = $2 AND destination_account_id = $3 \
           AND amount = $4 AND currency = $5",
    )
    .bind(outflow.family_id)
    .bind(outflow.account_id)
    .bind(inflow.account_id)
    .bind(outflow.amount)
    .bind(&currency)
    .fetch_all(db)
    .await?;

    let mut conn = db.acquire().await?;
    let mut on_schedule = HashSet::new();
    for candidate in &candidates {
        let rules = load_rules(&mut conn, candidate.id).await?;
        let matches = Schedule::from_row(candidate, &rules)
            .ok()
            .and_then(|schedule| schedule.matches_day(date).ok())
            .unwrap_or(false);
        if matches {
            on_schedule.insert(candidate.id);
        }
    }
    Ok(transfer_series_for(&candidates, date, |series, _| {
        on_schedule.contains(&series.id)
    })
    .cloned())
}

/// Sure's `create_from_transaction`: a manual series from one transaction. Its variance comes from
/// the account's matching entries over the last six months. The amount is stamped into the dedup
/// scope before the first insert, so an identical series collides rather than slipping through.
pub async fn create_from_transaction(
    db: &Db,
    clock: Clock,
    transaction_id: Uuid,
) -> Result<RecurringTransaction, SeriesError> {
    let entry = entry_of_transaction(db, transaction_id)
        .await?
        .ok_or(SeriesError::NotFound)?;
    let expected_day = entry.date.unwrap_or(clock.today).day() as i32;
    let currency = entry.currency.clone().unwrap_or_default();
    let by_merchant = entry.merchant_id.is_some();
    let amounts = find_matching_transaction_amounts(
        db,
        &MatchCriteria {
            family_id: entry.family_id,
            account_id: Some(entry.account_id),
            merchant_id: entry.merchant_id,
            name: if by_merchant {
                None
            } else {
                Some(entry.name.as_str())
            },
            currency: &currency,
            expected_day,
            amount: entry.amount,
            today: clock.today,
            lookback_months: 6,
        },
    )
    .await?;
    let band = variance_band(&amounts);
    let next = next_expected_date_from_today(expected_day, clock.today)?.unwrap_or(clock.today);

    let mut row = blank_series(entry.family_id, clock.today, clock.now);
    row.account_id = Some(entry.account_id);
    row.merchant_id = entry.merchant_id;
    row.name = if by_merchant {
        None
    } else {
        Some(entry.name.clone())
    };
    row.amount = entry.amount;
    row.dedup_scope = dedup_amount_key(entry.amount);
    row.currency = currency;
    row.expected_day_of_month = expected_day;
    row.last_occurrence_date = entry.date.unwrap_or(clock.today);
    row.next_expected_date = next;
    row.status = RecurringStatus::Active;
    row.bill_type = bill_type_for_amount(entry.amount);
    // Income stays uncategorised, as detection leaves it.
    row.category_id = if entry.amount < Decimal::ZERO {
        None
    } else {
        entry.category_id
    };
    row.occurrence_count = i32::try_from(amounts.len()).unwrap_or(i32::MAX);
    row.manual = true;
    row.expected_amount_min = band.map(|band| band.min);
    row.expected_amount_max = band.map(|band| band.max);
    row.expected_amount_avg = band.map(|band| band.avg);
    row.matcher_hints = if by_merchant {
        serde_json::json!({})
    } else {
        serde_json::json!({ "detected_name": entry.name })
    };
    create(db, clock, &mut row, &[]).await?;
    Ok(row)
}

/// Sure's `Transfer#name`: a payment into a liability account, else a transfer.
async fn transfer_name(conn: &mut PgConnection, account_id: Uuid) -> sqlx::Result<String> {
    let (name, liability): (Option<String>, bool) =
        sqlx::query_as("SELECT name, classification = 'liability' FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_one(conn)
            .await?;
    let name = name.unwrap_or_default();
    Ok(if liability {
        format!("Payment to {name}")
    } else {
        format!("Transfer to {name}")
    })
}

/// Sure's `create_from_transfer`: a recurring transfer from one Transfer pair. The series is keyed by
/// its day in `dedup_scope`, so the same accounts and amount on another day is another series.
pub async fn create_from_transfer(
    db: &Db,
    clock: Clock,
    transfer_id: Uuid,
) -> Result<RecurringTransaction, SeriesError> {
    let legs: (Uuid, Uuid) = sqlx::query_as(
        "SELECT outflow_transaction_id, inflow_transaction_id FROM transfers WHERE id = $1",
    )
    .bind(transfer_id)
    .fetch_optional(db)
    .await?
    .ok_or(SeriesError::NotFound)?;
    let (Some(outflow), Some(inflow)) = (
        entry_of_transaction(db, legs.0).await?,
        entry_of_transaction(db, legs.1).await?,
    ) else {
        return Err(SeriesError::MissingEntries);
    };
    let date = outflow.date.unwrap_or(clock.today);
    let expected_day = date.day() as i32;
    let name = transfer_name(&mut *db.acquire().await?, inflow.account_id).await?;
    let next = next_expected_date_from_today(expected_day, clock.today)?.unwrap_or(clock.today);

    let mut row = blank_series(outflow.family_id, clock.today, clock.now);
    row.account_id = Some(outflow.account_id);
    row.destination_account_id = Some(inflow.account_id);
    row.name = Some(name);
    row.dedup_scope = format!("day-{expected_day}");
    row.amount = outflow.amount;
    row.currency = outflow.currency.clone().unwrap_or_default();
    row.expected_day_of_month = expected_day;
    row.last_occurrence_date = date;
    row.next_expected_date = next;
    row.status = RecurringStatus::Active;
    row.bill_type = BillType::Transfer;
    row.occurrence_count = 1;
    row.manual = true;
    create(db, clock, &mut row, &[]).await?;
    Ok(row)
}

/// Sure's `find_matching_transaction_entries` criteria: the same fluctuating payment, in the band,
/// on the same day of month, within the lookback.
pub struct MatchCriteria<'a> {
    pub family_id: Uuid,
    /// The account's entries when set, else every entry of the family.
    pub account_id: Option<Uuid>,
    pub merchant_id: Option<Uuid>,
    /// The entry name a merchant-less series is matched on.
    pub name: Option<&'a str>,
    pub currency: &'a str,
    pub expected_day: i32,
    pub amount: Decimal,
    /// `Date.current`: the lookback counts back from here.
    pub today: NaiveDate,
    pub lookback_months: u32,
}

/// One matching entry: its id, amount and date.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct MatchedEntry {
    pub id: Uuid,
    pub amount: Decimal,
    pub date: NaiveDate,
}

/// Sure's `find_matching_transaction_entries`, newest first.
pub async fn find_matching_transaction_entries(
    db: &Db,
    criteria: &MatchCriteria<'_>,
) -> sqlx::Result<Vec<MatchedEntry>> {
    let lookback = criteria
        .today
        .checked_sub_months(Months::new(criteria.lookback_months))
        .unwrap_or(criteria.today);
    let double = criteria.amount * Decimal::from(2);
    let half = criteria.amount / Decimal::from(2);
    let (low, high) = if half <= double {
        (half, double)
    } else {
        (double, half)
    };
    sqlx::query_as(
        "SELECT entries.id, entries.amount, entries.date FROM entries \
           JOIN accounts ON accounts.id = entries.account_id \
           LEFT JOIN transactions ON transactions.id = entries.entryable_id \
         WHERE entries.entryable_type = 'Transaction' AND entries.currency = $1 \
           AND entries.date >= $2 \
           AND LEAST(ABS(EXTRACT(DAY FROM entries.date) - LEAST($3::int, EXTRACT(DAY FROM (DATE_TRUNC('month', entries.date) + INTERVAL '1 month' - INTERVAL '1 day')))), \
                     31 - ABS(EXTRACT(DAY FROM entries.date) - LEAST($3::int, EXTRACT(DAY FROM (DATE_TRUNC('month', entries.date) + INTERVAL '1 month' - INTERVAL '1 day'))))) <= 2 \
           AND entries.amount BETWEEN $4 AND $5 \
           AND (($6::uuid IS NOT NULL AND entries.account_id = $6) \
                OR ($6::uuid IS NULL AND accounts.family_id = $7)) \
           AND (($8::uuid IS NOT NULL AND transactions.merchant_id = $8) \
                OR ($8::uuid IS NULL AND entries.name = $9)) \
         ORDER BY entries.date DESC",
    )
    .bind(criteria.currency)
    .bind(lookback)
    .bind(criteria.expected_day)
    .bind(low)
    .bind(high)
    .bind(criteria.account_id)
    .bind(criteria.family_id)
    .bind(criteria.merchant_id)
    .bind(criteria.name)
    .fetch_all(db)
    .await
}

/// Sure's `find_matching_transaction_amounts`.
pub async fn find_matching_transaction_amounts(
    db: &Db,
    criteria: &MatchCriteria<'_>,
) -> sqlx::Result<Vec<Decimal>> {
    Ok(find_matching_transaction_entries(db, criteria)
        .await?
        .into_iter()
        .map(|entry| entry.amount)
        .collect())
}

/// The amounts an entry may take to belong to a series: the observed band when it spreads, else the
/// fixed amount (`amount_window_scope`).
fn amount_window(series: &RecurringTransaction) -> (Decimal, Decimal) {
    match (series.expected_amount_min, series.expected_amount_max) {
        (Some(min), Some(max)) if min < max => (min, max),
        _ => (series.amount, series.amount),
    }
}

/// Sure's `matching_transactions`: the entries a series would claim, newest first. A recurring
/// transfer matches the pair of legs between its two accounts. Anything else matches by amount
/// window, day window and merchant or name. The full schedule then keeps only real occurrences, so
/// an every-N cadence sheds same-day charges from off-cycle months.
pub async fn matching_transactions(
    db: &Db,
    series: &RecurringTransaction,
) -> Result<Vec<MatchedEntry>, SeriesError> {
    let mut conn = db.acquire().await?;
    let rules = load_rules(&mut conn, series.id).await?;
    drop(conn);
    let schedule = Schedule::from_row(series, &rules)?;
    let candidates = if super::series::is_transfer(series) {
        transfer_candidates(db, series).await?
    } else {
        single_candidates(db, series).await?
    };
    let mut matched = Vec::with_capacity(candidates.len());
    for entry in candidates {
        if schedule.matches_day(entry.date)? {
            matched.push(entry);
        }
    }
    Ok(matched)
}

async fn single_candidates(
    db: &Db,
    series: &RecurringTransaction,
) -> sqlx::Result<Vec<MatchedEntry>> {
    let (low, high) = amount_window(series);
    let name = super::series::matcher_name(series).map(str::to_owned);
    let sql = format!(
        "SELECT entries.id, entries.amount, entries.date FROM entries \
           JOIN accounts ON accounts.id = entries.account_id \
           LEFT JOIN transactions ON transactions.id = entries.entryable_id \
         WHERE entries.entryable_type = 'Transaction' AND entries.currency = $1 \
           AND entries.amount BETWEEN $2 AND $3 \
           AND {day_window} \
           AND (($4::uuid IS NOT NULL AND entries.account_id = $4) \
                OR ($4::uuid IS NULL AND accounts.family_id = $5)) \
           AND (($6::uuid IS NOT NULL AND transactions.merchant_id = $6) \
                OR ($6::uuid IS NULL AND entries.name = $7)) \
         ORDER BY entries.date DESC",
        day_window = Schedule::day_window_sql("$8::int", "$9::bigint"),
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(&series.currency)
        .bind(low)
        .bind(high)
        .bind(series.account_id)
        .bind(series.family_id)
        .bind(series.merchant_id)
        .bind(name)
        .bind(series.expected_day_of_month)
        .bind(DAY_MATCH_TOLERANCE)
        .fetch_all(db)
        .await
}

/// The outflow legs on the series' source account that were paired with an inflow on its destination.
async fn transfer_candidates(
    db: &Db,
    series: &RecurringTransaction,
) -> sqlx::Result<Vec<MatchedEntry>> {
    let (Some(account), Some(destination)) = (series.account_id, series.destination_account_id)
    else {
        return Ok(Vec::new());
    };
    let (low, high) = amount_window(series);
    let sql = format!(
        "SELECT entries.id, entries.amount, entries.date FROM entries \
         WHERE entries.entryable_type = 'Transaction' AND entries.currency = $1 \
           AND entries.account_id = $2 AND entries.amount BETWEEN $3 AND $4 \
           AND {day_window} \
           AND entries.entryable_id IN ( \
             SELECT transfers.outflow_transaction_id FROM transfers \
             WHERE transfers.inflow_transaction_id IN ( \
               SELECT e.entryable_id FROM entries e \
               WHERE e.account_id = $5 AND e.entryable_type = 'Transaction')) \
         ORDER BY entries.date DESC",
        day_window = Schedule::day_window_sql("$6::int", "$7::bigint"),
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(&series.currency)
        .bind(account)
        .bind(low)
        .bind(high)
        .bind(destination)
        .bind(series.expected_day_of_month)
        .bind(DAY_MATCH_TOLERANCE)
        .fetch_all(db)
        .await
}
