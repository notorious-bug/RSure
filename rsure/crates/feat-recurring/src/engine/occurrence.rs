//! Sure's `RecurringOccurrence` (app/models/recurring_occurrence.rb): one expected instance of a
//! recurring obligation. Stored status is `scheduled` plus the terminal `paid`, `skipped` and
//! `missed`. Upcoming, due, overdue and partially paid derive from dates and allocation sums.
//!
//! The pure functions take `today` and the sums of confirmed allocations as arguments. The database
//! functions below read those inputs from `recurring_occurrences`, `recurring_allocations` and
//! `recurring_transactions`, and take `Clock` for the timestamps they write.

use std::collections::HashMap;
use std::ops::RangeInclusive;

use chrono::{Duration, NaiveDate};
use kernel::db::Db;
use kernel::models::{
    AmountStrategy, OccurrenceStatus, RecurringAllocation, RecurringOccurrence,
    RecurringTransaction,
};
use kernel::money::{self, Money};
use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

use super::occurrence_generator::Clock;
use super::series;

/// `RecurringOccurrence::DEFAULT_NOTIFY_DAYS`: used when the series leaves its knob NULL.
pub const DEFAULT_NOTIFY_DAYS: i32 = 3;

/// `RecurringOccurrence::DEFAULT_GRACE_DAYS`: used when the series leaves its knob NULL.
pub const DEFAULT_GRACE_DAYS: i32 = 3;

/// `RecurringOccurrence::CLOSE_EPSILON`: payments within a cent of the expected amount count as full.
pub const CLOSE_EPSILON: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// Presentation state of an occurrence. `Closed` carries the terminal status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DerivedState {
    Upcoming,
    Due,
    Overdue,
    Closed(OccurrenceStatus),
}

/// The series fields an occurrence's amount is resolved from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeriesAmount {
    pub amount: Decimal,
    pub strategy: AmountStrategy,
    pub expected_amount_avg: Option<Decimal>,
}

/// `effective_due_on`: a snooze postpones the presented due date, never the schedule.
pub fn effective_due_on(due_on: NaiveDate, snoozed_until: Option<NaiveDate>) -> NaiveDate {
    snoozed_until.map_or(due_on, |snoozed| snoozed.max(due_on))
}

/// `resolved_expected_amount`: the occurrence's own amount when frozen or overridden, else the
/// series' amount under its strategy. `series_amount` overrides what the series says it costs now
/// (a price change pinning what a row claimed before the edit). `last_paid_total` is the previous
/// settled cycle's real charge, see [`last_paid_total`].
pub fn resolved_expected_amount(
    expected_amount: Option<Decimal>,
    series: &SeriesAmount,
    series_amount: Option<Decimal>,
    last_paid_total: Option<Decimal>,
) -> Decimal {
    if let Some(expected) = expected_amount {
        return expected;
    }
    let fallback = series_amount.unwrap_or(series.amount);
    let amount = match series.strategy {
        AmountStrategy::Average => series.expected_amount_avg.unwrap_or(fallback),
        AmountStrategy::Last => last_paid_total.unwrap_or(fallback),
        AmountStrategy::Fixed => fallback,
    };
    amount.abs()
}

/// `last_paid_total`: what the last settled cycle actually cost, from its confirmed allocations.
/// `None` when there is no such cycle or it carried no payment.
pub fn last_paid_total(previous_confirmed_total: Option<Decimal>) -> Option<Decimal> {
    previous_confirmed_total.filter(|total| *total > Decimal::ZERO)
}

/// `derived_state`: stored status for closed rows; for scheduled ones, overdue after the grace
/// period, due inside the notify window, upcoming otherwise. A snooze moves the presented due date.
pub fn derived_state(
    status: OccurrenceStatus,
    due_on: NaiveDate,
    snoozed_until: Option<NaiveDate>,
    notify_days: Option<i32>,
    grace_days: Option<i32>,
    today: NaiveDate,
) -> DerivedState {
    if status != OccurrenceStatus::Scheduled {
        return DerivedState::Closed(status);
    }
    let due = effective_due_on(due_on, snoozed_until);
    let grace = i64::from(grace_days.unwrap_or(DEFAULT_GRACE_DAYS));
    let notify = i64::from(notify_days.unwrap_or(DEFAULT_NOTIFY_DAYS));
    if today > shift(due, grace) {
        DerivedState::Overdue
    } else if today >= shift(due, -notify) {
        DerivedState::Due
    } else {
        DerivedState::Upcoming
    }
}

/// `overdue?`: the state counts only for an active series. A leftover of a paused or ended bill is
/// neither late nor due, while `derived_state` stays raw for the matcher.
pub fn is_overdue(series_active: bool, state: DerivedState) -> bool {
    series_active && state == DerivedState::Overdue
}

/// `due?`: see [`is_overdue`].
pub fn is_due(series_active: bool, state: DerivedState) -> bool {
    series_active && state == DerivedState::Due
}

/// `remaining_amount`: what is still owed, never negative.
pub fn remaining_amount(resolved: Decimal, confirmed: Decimal) -> Decimal {
    (resolved - confirmed).max(Decimal::ZERO)
}

/// `partially_paid?`: some payment in, and less than the expected amount. Exact sum, not tolerance.
pub fn partially_paid(scheduled: bool, confirmed: Decimal, resolved: Decimal) -> bool {
    scheduled && confirmed > Decimal::ZERO && confirmed < resolved
}

/// `overpaid?`: beyond the tolerance band the matcher uses. A payment inside the band is the bill's
/// real amount.
pub fn overpaid(confirmed: Decimal, resolved: Decimal, tolerance_pct: Decimal) -> bool {
    let band = resolved * (tolerance_pct / Decimal::from(100));
    let threshold = band.max(CLOSE_EPSILON);
    confirmed > resolved + threshold
}

/// `remaining_spending_money`: the remaining amount times the series' spending share, rounded to the
/// currency's precision. `share` is `None` for a series never split (all spending).
pub fn remaining_spending(remaining: Decimal, share: Option<Decimal>, currency_dp: u32) -> Decimal {
    let share = share.unwrap_or(Decimal::ONE);
    money::round(remaining * share, currency_dp)
}

fn shift(date: NaiveDate, days: i64) -> NaiveDate {
    Duration::try_days(days)
        .and_then(|delta| date.checked_add_signed(delta))
        .unwrap_or(date)
}

// --- Database. Each function takes the caller's connection; the `Db` wrappers acquire one. ---

/// `resolved_expected_amount` read from the database: the previous settled cycle's confirmed total
/// feeds the `last` strategy.
pub async fn resolve_expected_amount(
    conn: &mut PgConnection,
    occurrence: &RecurringOccurrence,
    series: &RecurringTransaction,
) -> sqlx::Result<Decimal> {
    let last = if series.amount_strategy == AmountStrategy::Last {
        let previous: Option<Decimal> = sqlx::query_scalar(
            "SELECT (SELECT COALESCE(SUM(a.allocated_amount), 0) FROM recurring_allocations a \
               WHERE a.recurring_occurrence_id = o.id AND a.state = 'confirmed') \
             FROM recurring_occurrences o \
             WHERE o.recurring_transaction_id = $1 AND o.family_id = $2 \
               AND o.status = 'paid' AND o.due_on < $3 \
             ORDER BY o.due_on DESC LIMIT 1",
        )
        .bind(series.id)
        .bind(occurrence.family_id)
        .bind(occurrence.due_on)
        .fetch_optional(&mut *conn)
        .await?;
        last_paid_total(previous)
    } else {
        None
    };
    Ok(resolved_expected_amount(
        occurrence.expected_amount,
        &SeriesAmount {
            amount: series.amount,
            strategy: series.amount_strategy,
            expected_amount_avg: series.expected_amount_avg,
        },
        None,
        last,
    ))
}

/// The sum of the confirmed allocations of an occurrence (`confirmed_allocated`).
pub async fn confirmed_allocated(
    conn: &mut PgConnection,
    occurrence_id: Uuid,
) -> sqlx::Result<Decimal> {
    sqlx::query_scalar(
        "SELECT COALESCE(SUM(allocated_amount), 0) FROM recurring_allocations \
         WHERE recurring_occurrence_id = $1 AND state = 'confirmed'",
    )
    .bind(occurrence_id)
    .fetch_one(conn)
    .await
}

/// The number of confirmed allocations of an occurrence.
pub async fn confirmed_count(conn: &mut PgConnection, occurrence_id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_allocations \
         WHERE recurring_occurrence_id = $1 AND state = 'confirmed'",
    )
    .bind(occurrence_id)
    .fetch_one(conn)
    .await
}

/// The confirmed allocations of an occurrence, oldest first.
pub async fn confirmed_allocations(
    conn: &mut PgConnection,
    occurrence_id: Uuid,
) -> sqlx::Result<Vec<RecurringAllocation>> {
    sqlx::query_as(
        "SELECT * FROM recurring_allocations \
         WHERE recurring_occurrence_id = $1 AND state = 'confirmed' \
         ORDER BY created_at, id",
    )
    .bind(occurrence_id)
    .fetch_all(conn)
    .await
}

/// `remaining_amount` read from the database.
pub async fn remaining(
    conn: &mut PgConnection,
    occurrence: &RecurringOccurrence,
    series: &RecurringTransaction,
) -> sqlx::Result<Decimal> {
    let resolved = resolve_expected_amount(conn, occurrence, series).await?;
    let confirmed = confirmed_allocated(conn, occurrence.id).await?;
    Ok(remaining_amount(resolved, confirmed))
}

/// Re-reads an occurrence by id, as Rails' `reload` does.
pub async fn reload(
    conn: &mut PgConnection,
    occurrence_id: Uuid,
) -> sqlx::Result<RecurringOccurrence> {
    sqlx::query_as("SELECT * FROM recurring_occurrences WHERE id = $1")
        .bind(occurrence_id)
        .fetch_one(conn)
        .await
}

/// Sure's `close!`: stores the terminal status and freezes the resolved amount, so the row is
/// self-contained history. Returns the updated row.
pub async fn close_in(
    conn: &mut PgConnection,
    occurrence: &RecurringOccurrence,
    series: &RecurringTransaction,
    status: OccurrenceStatus,
    source: &str,
    clock: Clock,
) -> sqlx::Result<RecurringOccurrence> {
    let expected = resolve_expected_amount(conn, occurrence, series).await?;
    sqlx::query_as(
        "UPDATE recurring_occurrences \
         SET status = $2, expected_amount = $3, closed_at = $4, closed_source = $5, updated_at = $4 \
         WHERE id = $1 RETURNING *",
    )
    .bind(occurrence.id)
    .bind(status.as_str())
    .bind(expected)
    .bind(clock.now)
    .bind(source)
    .fetch_one(conn)
    .await
}

/// Sure's `reopen!`: back to scheduled. The frozen amount stays as an explicit override.
pub async fn reopen_in(
    conn: &mut PgConnection,
    occurrence_id: Uuid,
    clock: Clock,
) -> sqlx::Result<RecurringOccurrence> {
    sqlx::query_as(
        "UPDATE recurring_occurrences \
         SET status = 'scheduled', closed_at = NULL, closed_source = NULL, updated_at = $2 \
         WHERE id = $1 RETURNING *",
    )
    .bind(occurrence_id)
    .bind(clock.now)
    .fetch_one(conn)
    .await
}

/// The occurrence of `family_id` with `occurrence_id`, or `RowNotFound`.
async fn family_occurrence(
    db: &Db,
    family_id: Uuid,
    occurrence_id: Uuid,
) -> sqlx::Result<RecurringOccurrence> {
    sqlx::query_as("SELECT * FROM recurring_occurrences WHERE id = $1 AND family_id = $2")
        .bind(occurrence_id)
        .bind(family_id)
        .fetch_one(db)
        .await
}

/// Closes an occurrence with `status` and `source`, as `close!` does.
pub async fn close(
    db: &Db,
    family_id: Uuid,
    occurrence_id: Uuid,
    status: OccurrenceStatus,
    source: &str,
    clock: Clock,
) -> sqlx::Result<RecurringOccurrence> {
    let mut tx = db.begin().await?;
    let occurrence = sqlx::query_as::<_, RecurringOccurrence>(
        "SELECT * FROM recurring_occurrences WHERE id = $1 AND family_id = $2 FOR UPDATE",
    )
    .bind(occurrence_id)
    .bind(family_id)
    .fetch_one(&mut *tx)
    .await?;
    let series: RecurringTransaction =
        sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1 AND family_id = $2")
            .bind(occurrence.recurring_transaction_id)
            .bind(family_id)
            .fetch_one(&mut *tx)
            .await?;
    let closed = close_in(&mut *tx, &occurrence, &series, status, source, clock).await?;
    tx.commit().await?;
    Ok(closed)
}

/// Sure's `skip!`: closes the occurrence as skipped by the user.
pub async fn skip(
    db: &Db,
    family_id: Uuid,
    occurrence_id: Uuid,
    clock: Clock,
) -> sqlx::Result<RecurringOccurrence> {
    close(
        db,
        family_id,
        occurrence_id,
        OccurrenceStatus::Skipped,
        "user",
        clock,
    )
    .await
}

/// Sure's `reopen!` for a family's occurrence.
pub async fn reopen(
    db: &Db,
    family_id: Uuid,
    occurrence_id: Uuid,
    clock: Clock,
) -> sqlx::Result<RecurringOccurrence> {
    family_occurrence(db, family_id, occurrence_id).await?;
    let mut conn = db.acquire().await?;
    reopen_in(&mut conn, occurrence_id, clock).await
}

/// Sure's `snooze!`: postpones the presented due date, never the schedule.
pub async fn snooze(
    db: &Db,
    family_id: Uuid,
    occurrence_id: Uuid,
    until: NaiveDate,
    clock: Clock,
) -> sqlx::Result<RecurringOccurrence> {
    sqlx::query_as(
        "UPDATE recurring_occurrences SET snoozed_until = $3, updated_at = $4 \
         WHERE id = $1 AND family_id = $2 RETURNING *",
    )
    .bind(occurrence_id)
    .bind(family_id)
    .bind(until)
    .bind(clock.now)
    .fetch_one(db)
    .await
}

/// Sure's `override_amount!`: pins the amount, or returns to the series' amount with `None` (a blank
/// amount is `None`).
pub async fn override_amount(
    db: &Db,
    family_id: Uuid,
    occurrence_id: Uuid,
    amount: Option<Decimal>,
    clock: Clock,
) -> sqlx::Result<RecurringOccurrence> {
    sqlx::query_as(
        "UPDATE recurring_occurrences SET expected_amount = $3, updated_at = $4 \
         WHERE id = $1 AND family_id = $2 RETURNING *",
    )
    .bind(occurrence_id)
    .bind(family_id)
    .bind(amount)
    .bind(clock.now)
    .fetch_one(db)
    .await
}

/// The part of each series' charge that is spending, keyed by series id, for the series whose
/// charges get split (`RecurringOccurrence.spending_shares`). Series never split are absent: all of
/// their spending.
pub async fn spending_shares(
    conn: &mut PgConnection,
    family_id: Uuid,
    series_ids: &[Uuid],
) -> sqlx::Result<HashMap<Uuid, Decimal>> {
    if series_ids.is_empty() {
        return Ok(HashMap::new());
    }
    // The latest split charge of each series: an allocation on a split parent, newest first.
    let latest_splits: Vec<(Uuid, Uuid, Decimal)> = sqlx::query_as(
        "SELECT DISTINCT ON (o.recurring_transaction_id) \
             o.recurring_transaction_id, e.id, e.amount \
         FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         JOIN entries e ON e.id = a.entry_id \
         WHERE a.state = 'confirmed' AND o.family_id = $1 \
           AND o.recurring_transaction_id = ANY($2) \
           AND a.entry_id IN (SELECT parent_entry_id FROM entries WHERE parent_entry_id IS NOT NULL) \
         ORDER BY o.recurring_transaction_id, e.date DESC, e.id DESC",
    )
    .bind(family_id)
    .bind(series_ids)
    .fetch_all(&mut *conn)
    .await?;
    if latest_splits.is_empty() {
        return Ok(HashMap::new());
    }

    // Kinds that never count as spending. A contribution to an investment account counts only when
    // the family counts investing as spending (`Family#analytics_excluded_kinds`).
    let investing_is_spending: bool = sqlx::query_scalar(
        "SELECT investment_contributions_as_spending FROM families WHERE id = $1",
    )
    .bind(family_id)
    .fetch_one(&mut *conn)
    .await?;
    let mut excluded_kinds = vec![
        "funds_movement".to_string(),
        "one_time".to_string(),
        "cc_payment".to_string(),
    ];
    if !investing_is_spending {
        excluded_kinds.push("investment_contribution".to_string());
    }

    let parent_ids: Vec<Uuid> = latest_splits
        .iter()
        .map(|(_, entry_id, _)| *entry_id)
        .collect();
    let spent: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT e.parent_entry_id, SUM(e.amount) FROM entries e \
         JOIN accounts acc ON acc.id = e.account_id \
         JOIN transactions t ON t.id = e.entryable_id \
         WHERE e.parent_entry_id = ANY($1) AND e.excluded = FALSE \
           AND e.entryable_type = 'Transaction' AND acc.family_id = $2 \
           AND NOT (t.kind = ANY($3)) \
         GROUP BY e.parent_entry_id",
    )
    .bind(&parent_ids)
    .bind(family_id)
    .bind(&excluded_kinds)
    .fetch_all(&mut *conn)
    .await?;
    let spent: HashMap<Uuid, Decimal> = spent.into_iter().collect();

    Ok(latest_splits
        .into_iter()
        .filter(|(_, _, amount)| *amount > Decimal::ZERO)
        .map(|(series_id, entry_id, amount)| {
            let spent = spent.get(&entry_id).copied().unwrap_or(Decimal::ZERO);
            (
                series_id,
                (spent / amount).clamp(Decimal::ZERO, Decimal::ONE),
            )
        })
        .collect())
}

/// An open bill due in the requested dates, with what the read needs to show its remainder.
#[derive(Debug, Clone)]
pub struct OpenBillDue {
    pub occurrence: RecurringOccurrence,
    pub series: RecurringTransaction,
    pub resolved: Decimal,
    pub confirmed_allocated: Decimal,
    /// `None` when the series is never split (all spending).
    pub spending_share: Option<Decimal>,
}

impl OpenBillDue {
    pub fn remaining_amount(&self) -> Decimal {
        remaining_amount(self.resolved, self.confirmed_allocated)
    }

    /// `remaining_spending_money`.
    pub fn remaining_spending_money(&self) -> Money {
        spending_money(
            self.remaining_amount(),
            self.spending_share,
            &self.occurrence.currency,
        )
    }
}

fn spending_money(remaining: Decimal, share: Option<Decimal>, currency: &str) -> Money {
    let dp = Money::new(Decimal::ZERO, currency)
        .currency()
        .default_precision;
    Money::new(remaining_spending(remaining, share, dp), currency)
}

/// `RecurringOccurrence.open_bills_due`: the family's open bill occurrences due within `dates`,
/// with their confirmed sums and spending shares read in grouped queries.
pub async fn open_bills_due(
    db: &Db,
    family_id: Uuid,
    dates: RangeInclusive<NaiveDate>,
) -> sqlx::Result<Vec<OpenBillDue>> {
    let mut conn = db.acquire().await?;
    let occurrences: Vec<RecurringOccurrence> = sqlx::query_as(
        "SELECT o.* FROM recurring_occurrences o \
         JOIN recurring_transactions rt ON rt.id = o.recurring_transaction_id \
         WHERE o.family_id = $1 AND rt.family_id = $1 AND o.status = 'scheduled' \
           AND o.due_on BETWEEN $2 AND $3 \
         ORDER BY o.due_on, o.id",
    )
    .bind(family_id)
    .bind(dates.start())
    .bind(dates.end())
    .fetch_all(&mut *conn)
    .await?;

    let series_ids: Vec<Uuid> = occurrences
        .iter()
        .map(|occurrence| occurrence.recurring_transaction_id)
        .collect();
    let series_rows: Vec<RecurringTransaction> = sqlx::query_as(
        "SELECT * FROM recurring_transactions WHERE family_id = $1 AND id = ANY($2)",
    )
    .bind(family_id)
    .bind(&series_ids)
    .fetch_all(&mut *conn)
    .await?;
    let series_by_id: HashMap<Uuid, RecurringTransaction> =
        series_rows.into_iter().map(|row| (row.id, row)).collect();

    let bills: Vec<(RecurringOccurrence, RecurringTransaction)> = occurrences
        .into_iter()
        .filter_map(|occurrence| {
            let series = series_by_id
                .get(&occurrence.recurring_transaction_id)?
                .clone();
            series::is_bill(&series).then_some((occurrence, series))
        })
        .collect();

    let occurrence_ids: Vec<Uuid> = bills.iter().map(|(occurrence, _)| occurrence.id).collect();
    let sums: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT recurring_occurrence_id, SUM(allocated_amount) FROM recurring_allocations \
         WHERE recurring_occurrence_id = ANY($1) AND state = 'confirmed' \
         GROUP BY recurring_occurrence_id",
    )
    .bind(&occurrence_ids)
    .fetch_all(&mut *conn)
    .await?;
    let sums: HashMap<Uuid, Decimal> = sums.into_iter().collect();

    let bill_series_ids: Vec<Uuid> = bills.iter().map(|(_, series)| series.id).collect();
    let shares = spending_shares(&mut conn, family_id, &bill_series_ids).await?;

    let mut due = Vec::with_capacity(bills.len());
    for (occurrence, series) in bills {
        let resolved = resolve_expected_amount(&mut conn, &occurrence, &series).await?;
        due.push(OpenBillDue {
            confirmed_allocated: sums.get(&occurrence.id).copied().unwrap_or(Decimal::ZERO),
            spending_share: shares.get(&series.id).copied(),
            resolved,
            occurrence,
            series,
        });
    }
    Ok(due)
}

/// `RecurringOccurrence#remaining_spending_money` for one occurrence of a family.
pub async fn remaining_spending_money(
    db: &Db,
    family_id: Uuid,
    occurrence_id: Uuid,
) -> sqlx::Result<Money> {
    let occurrence = family_occurrence(db, family_id, occurrence_id).await?;
    let mut conn = db.acquire().await?;
    let series: RecurringTransaction =
        sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1 AND family_id = $2")
            .bind(occurrence.recurring_transaction_id)
            .bind(family_id)
            .fetch_one(&mut *conn)
            .await?;
    let remaining = remaining(&mut conn, &occurrence, &series).await?;
    let shares = spending_shares(&mut conn, family_id, &[series.id]).await?;
    Ok(spending_money(
        remaining,
        shares.get(&series.id).copied(),
        &occurrence.currency,
    ))
}
