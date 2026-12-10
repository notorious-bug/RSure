//! Price history of a series. Port of Sure's `RecurringTransaction::PriceChangeDetector`,
//! `RecurringPriceChange` and `RecurringMatchRejection`.
//!
//! Two consecutive paid occurrences, each settled by a single confirmed payment, agreeing on an
//! amount different from the series' is a price change, not noise. One odd charge never is.
//! Auto-detected series get their amount updated; manually declared series only get the change
//! recorded, since the user stated that amount and the user changes it.

use std::collections::HashMap;

use chrono::{NaiveDate, NaiveDateTime};
use kernel::db::Db;
use kernel::models::{
    PriceChangeSource, RecurringAllocation, RecurringMatchRejection, RecurringOccurrence,
    RecurringPriceChange, RecurringTransaction,
};
use rust_decimal::Decimal;
use uuid::Uuid;

/// Amounts within this of each other are the same amount.
pub const EPSILON: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// A tenth either way is worth a top notice and a word on the bill's row.
pub const MATERIAL_SHIFT: Decimal = Decimal::from_parts(1, 0, 0, false, 1);

/// The number of latest paid occurrences compared to find a price change.
pub const RECENT_LIMIT: usize = 2;

const SERIES_BATCH_SIZE: i64 = 1000;

/// How far the price moved, as a signed fraction of what it was. Zero when there was no previous
/// price to measure against.
pub fn shift(change: &RecurringPriceChange) -> Decimal {
    if change.previous_amount > Decimal::ZERO {
        (change.new_amount - change.previous_amount) / change.previous_amount
    } else {
        Decimal::ZERO
    }
}

pub fn is_material(change: &RecurringPriceChange) -> bool {
    shift(change).abs() >= MATERIAL_SHIFT
}

/// Detects price changes of the family's active, outflow series, and records them. Returns how
/// many changes were recorded. `now` stamps the rows written.
pub async fn detect(db: &Db, family_id: Uuid, now: NaiveDateTime) -> sqlx::Result<usize> {
    let mut changes = 0;
    let mut after = Uuid::nil();
    loop {
        let batch: Vec<RecurringTransaction> = sqlx::query_as(
            "SELECT * FROM recurring_transactions \
             WHERE family_id = $1 AND status = 'active' AND amount > 0 AND id > $2 \
             ORDER BY id LIMIT $3",
        )
        .bind(family_id)
        .bind(after)
        .bind(SERIES_BATCH_SIZE)
        .fetch_all(db)
        .await?;
        let Some(last) = batch.last() else {
            return Ok(changes);
        };
        after = last.id;
        let full_batch = batch.len() as i64 == SERIES_BATCH_SIZE;

        let ids: Vec<Uuid> = batch.iter().map(|series| series.id).collect();
        let mut recent = recent_paid_occurrences(db, &ids).await?;
        for series in &batch {
            let recent = recent.remove(&series.id).unwrap_or_default();
            if detect_for(db, series, &recent, now).await? {
                changes += 1;
            }
        }

        if !full_batch {
            return Ok(changes);
        }
    }
}

/// A paid occurrence with its confirmed allocations.
struct PaidOccurrence {
    occurrence: RecurringOccurrence,
    allocations: Vec<RecurringAllocation>,
}

/// The latest `RECENT_LIMIT` paid occurrences of each series, newest first. Ties on the due date
/// go to the most recently created occurrence (the later correction wins).
async fn recent_paid_occurrences(
    db: &Db,
    series_ids: &[Uuid],
) -> sqlx::Result<HashMap<Uuid, Vec<PaidOccurrence>>> {
    if series_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let occurrences: Vec<RecurringOccurrence> = sqlx::query_as(
        "SELECT * FROM ( \
             SELECT recurring_occurrences.*, ROW_NUMBER() OVER ( \
                 PARTITION BY recurring_occurrences.recurring_transaction_id \
                 ORDER BY recurring_occurrences.due_on DESC, recurring_occurrences.created_at DESC, \
                 recurring_occurrences.id DESC) AS recency_rank \
             FROM recurring_occurrences \
             WHERE recurring_occurrences.status = 'paid' \
               AND recurring_occurrences.recurring_transaction_id = ANY($1) \
         ) ranked \
         WHERE ranked.recency_rank <= $2 \
         ORDER BY ranked.recurring_transaction_id, ranked.due_on DESC, ranked.created_at DESC, \
         ranked.id DESC",
    )
    .bind(series_ids)
    .bind(RECENT_LIMIT as i64)
    .fetch_all(db)
    .await?;

    let occurrence_ids: Vec<Uuid> = occurrences.iter().map(|occurrence| occurrence.id).collect();
    let allocations: Vec<RecurringAllocation> = sqlx::query_as(
        "SELECT * FROM recurring_allocations \
         WHERE recurring_occurrence_id = ANY($1) AND state = 'confirmed'",
    )
    .bind(&occurrence_ids)
    .fetch_all(db)
    .await?;

    let mut allocations_by_occurrence: HashMap<Uuid, Vec<RecurringAllocation>> = HashMap::new();
    for allocation in allocations {
        allocations_by_occurrence
            .entry(allocation.recurring_occurrence_id)
            .or_default()
            .push(allocation);
    }

    let mut by_series: HashMap<Uuid, Vec<PaidOccurrence>> = HashMap::new();
    for occurrence in occurrences {
        let allocations = allocations_by_occurrence
            .remove(&occurrence.id)
            .unwrap_or_default();
        by_series
            .entry(occurrence.recurring_transaction_id)
            .or_default()
            .push(PaidOccurrence {
                occurrence,
                allocations,
            });
    }
    Ok(by_series)
}

async fn detect_for(
    db: &Db,
    series: &RecurringTransaction,
    recent: &[PaidOccurrence],
    now: NaiveDateTime,
) -> sqlx::Result<bool> {
    if recent.len() != RECENT_LIMIT {
        return Ok(false);
    }

    // Only single-payment settlements speak to the price; a pile of partials says nothing about
    // what the biller charges.
    let mut settlements = Vec::with_capacity(RECENT_LIMIT);
    for paid in recent {
        match paid.allocations.as_slice() {
            [only] => settlements.push(only),
            _ => return Ok(false),
        }
    }
    let (newest, older) = (settlements[0], settlements[1]);

    if (newest.allocated_amount - older.allocated_amount).abs() > EPSILON {
        return Ok(false);
    }
    let new_amount = newest.allocated_amount;
    if (new_amount - series.amount.abs()).abs() <= EPSILON {
        return Ok(false);
    }

    let effective_on = recent[0].occurrence.due_on;
    if price_change_on(db, series.id, effective_on).await? {
        return Ok(false);
    }
    if latest_new_amount(db, series.id).await? == Some(new_amount) {
        return Ok(false);
    }

    let mut tx = db.begin().await?;
    match record_change(
        &mut tx,
        series,
        effective_on,
        new_amount,
        newest.entry_id,
        now,
    )
    .await
    {
        Ok(()) => {
            tx.commit().await?;
            Ok(true)
        }
        Err(error) if is_unique_violation(&error) => {
            tx.rollback().await?;
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

async fn record_change(
    tx: &mut sqlx::PgConnection,
    series: &RecurringTransaction,
    effective_on: NaiveDate,
    new_amount: Decimal,
    entry_id: Option<Uuid>,
    now: NaiveDateTime,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO recurring_price_changes \
         (recurring_transaction_id, effective_on, previous_amount, new_amount, currency, source, \
          entry_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8)",
    )
    .bind(series.id)
    .bind(effective_on)
    .bind(series.amount.abs())
    .bind(new_amount)
    .bind(&series.currency)
    .bind(PriceChangeSource::Detected.as_str())
    .bind(entry_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    if !series.manual {
        sqlx::query("UPDATE recurring_transactions SET amount = $2, updated_at = $3 WHERE id = $1")
            .bind(series.id)
            .bind(new_amount)
            .bind(now)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

async fn price_change_on(db: &Db, series_id: Uuid, effective_on: NaiveDate) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM recurring_price_changes \
         WHERE recurring_transaction_id = $1 AND effective_on = $2)",
    )
    .bind(series_id)
    .bind(effective_on)
    .fetch_one(db)
    .await
}

async fn latest_new_amount(db: &Db, series_id: Uuid) -> sqlx::Result<Option<Decimal>> {
    sqlx::query_scalar(
        "SELECT new_amount FROM recurring_price_changes \
         WHERE recurring_transaction_id = $1 \
         ORDER BY effective_on DESC, created_at DESC, id DESC LIMIT 1",
    )
    .bind(series_id)
    .fetch_optional(db)
    .await
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.is_unique_violation())
}

/// Records that the user rejected `entry_id` as a match for the series, so the matcher never
/// suggests that pair again. Rejections are sticky: rejecting twice keeps one row. Fails with
/// `RowNotFound` when the series is not in `family_id`.
pub async fn reject_match(
    db: &Db,
    family_id: Uuid,
    series_id: Uuid,
    entry_id: Uuid,
    now: NaiveDateTime,
) -> sqlx::Result<RecurringMatchRejection> {
    sqlx::query_as(
        "INSERT INTO recurring_match_rejections \
         (recurring_transaction_id, entry_id, created_at, updated_at) \
         SELECT rt.id, $3, $4, $4 FROM recurring_transactions rt \
         WHERE rt.id = $1 AND rt.family_id = $2 \
         ON CONFLICT (recurring_transaction_id, entry_id) \
         DO UPDATE SET updated_at = EXCLUDED.updated_at \
         RETURNING *",
    )
    .bind(series_id)
    .bind(family_id)
    .bind(entry_id)
    .bind(now)
    .fetch_one(db)
    .await
}

/// The entries the user rejected for a series of `family_id`.
pub async fn rejected_entry_ids(
    db: &Db,
    family_id: Uuid,
    series_id: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT rejection.entry_id FROM recurring_match_rejections rejection \
         JOIN recurring_transactions rt ON rt.id = rejection.recurring_transaction_id \
         WHERE rejection.recurring_transaction_id = $1 AND rt.family_id = $2 \
         ORDER BY rejection.created_at, rejection.id",
    )
    .bind(series_id)
    .bind(family_id)
    .fetch_all(db)
    .await
}
