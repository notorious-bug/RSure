//! WS-23a: cleaner (see plan/workstreams/WS-23-recurring-bills.md for the Sure file it ports).
//!
//! Sure's `RecurringTransaction::Cleaner`: retires stale series, deletes detected suggestions that
//! have become transfers, and removes old inactive detected series.

use chrono::{Months, NaiveDate};
use kernel::db::Db;
use kernel::models::{RecurrenceRule as Row, RecurringStatus, RecurringTransaction};
use rust_decimal::Decimal;
use sqlx::AssertSqlSafe;
use thiserror::Error;
use uuid::Uuid;

use super::occurrence_generator::Clock;
use super::schedule::{DAY_MATCH_TOLERANCE, Schedule, ScheduleError};
use super::series::{is_transfer, matcher_name, should_be_inactive, staleness_threshold_date};
use super::series_create::{self, SeriesError};

/// `Transaction::TRANSFER_KINDS`.
const TRANSFER_KINDS: [&str; 4] = [
    "funds_movement",
    "cc_payment",
    "loan_payment",
    "investment_contribution",
];

#[derive(Debug, Error)]
pub enum CleanerError {
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
    #[error(transparent)]
    Series(#[from] SeriesError),
}

/// One transaction entry that a series matches: its id, the transaction it belongs to and its date.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct MatchedRow {
    pub id: Uuid,
    pub entryable_id: Option<Uuid>,
    pub date: NaiveDate,
}

pub struct Cleaner<'a> {
    db: &'a Db,
    family_id: Uuid,
    clock: Clock,
}

impl<'a> Cleaner<'a> {
    pub fn new(db: &'a Db, family_id: Uuid, clock: Clock) -> Self {
        Self {
            db,
            family_id,
            clock,
        }
    }

    /// Sure's `cleanup_stale_transactions`: marks an active series inactive when none of its matching
    /// transactions falls inside its staleness window. Returns the number marked.
    pub async fn cleanup_stale_transactions(&self) -> Result<u64, CleanerError> {
        let active: Vec<RecurringTransaction> = sqlx::query_as(
            "SELECT * FROM recurring_transactions WHERE family_id = $1 AND status = 'active' \
             ORDER BY created_at, id",
        )
        .bind(self.family_id)
        .fetch_all(self.db)
        .await?;

        let mut stale_count = 0;
        for row in active {
            let rules = self.rules_of(row.id).await?;
            let schedule = Schedule::from_row(&row, &rules)?;
            if !should_be_inactive(&row, &schedule, self.clock.today) {
                continue;
            }

            // Double-check whether any recent matching transactions remain.
            let threshold = staleness_threshold_date(&row, &schedule, self.clock.today);
            let mut recent: Vec<MatchedRow> = matching_transactions(self.db, &row, &rules)
                .await?
                .into_iter()
                .filter(|entry| entry.date >= threshold)
                .collect();
            if is_transfer(&row) {
                recent = self.unclaimed_by_other_series(&row, recent).await?;
            }

            if recent.is_empty() {
                series_create::mark_inactive(self.db, self.clock, row.id).await?;
                stale_count += 1;
            }
        }
        Ok(stale_count)
    }

    /// Sure's `retire_transfer_suggestions`: deletes a detected suggestion whose every match is now a
    /// confirmed transfer leg. The series in `claimed_ids` (charges detection just attributed) and
    /// manual, confirmed and recurring-transfer series are never touched. Returns the number deleted.
    pub async fn retire_transfer_suggestions(
        &self,
        claimed_ids: &[Uuid],
    ) -> Result<u64, CleanerError> {
        let candidates: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM recurring_transactions \
             WHERE family_id = $1 AND status = 'suggested' AND manual = FALSE \
               AND destination_account_id IS NULL AND NOT (id = ANY($2)) \
             ORDER BY id",
        )
        .bind(self.family_id)
        .bind(claimed_ids)
        .fetch_all(self.db)
        .await?;

        let mut retired_count = 0;
        for id in candidates {
            let Some(scanned) = series_create::load(self.db, id).await? else {
                continue;
            };
            if !self.matches_only_transfer_legs(&scanned).await? {
                continue;
            }

            // Re-check under a row lock: the user may have confirmed or dismissed the suggestion, an
            // import may have marked it manual, or one of its transfers may have been unlinked.
            let mut tx = self.db.begin().await?;
            let locked: Option<RecurringTransaction> =
                sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1 FOR UPDATE")
                    .bind(id)
                    .fetch_optional(&mut *tx)
                    .await?;
            let retire = match locked {
                Some(row) => {
                    row.status == RecurringStatus::Suggested
                        && !row.manual
                        && self.matches_only_transfer_legs(&row).await?
                }
                None => false,
            };
            if retire {
                destroy_in(&mut tx, id).await?;
                retired_count += 1;
            }
            tx.commit().await?;
        }
        Ok(retired_count)
    }

    /// Sure's `remove_old_inactive_transactions`: destroys detected inactive series untouched for six
    /// months. Manual series are never removed. Returns the number destroyed.
    pub async fn remove_old_inactive_transactions(&self) -> Result<u64, CleanerError> {
        let six_months_ago = self
            .clock
            .now
            .checked_sub_months(Months::new(6))
            .unwrap_or(self.clock.now);
        let stale: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM recurring_transactions \
             WHERE family_id = $1 AND status = 'inactive' AND manual = FALSE AND updated_at < $2 \
             ORDER BY id",
        )
        .bind(self.family_id)
        .bind(six_months_ago)
        .fetch_all(self.db)
        .await?;

        let mut removed = 0;
        for id in stale {
            if series_create::destroy(self.db, id).await? {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Sure's `matches_only_transfer_legs?`: the series matches something, and every match is a
    /// transfer leg.
    async fn matches_only_transfer_legs(
        &self,
        row: &RecurringTransaction,
    ) -> Result<bool, CleanerError> {
        let rules = self.rules_of(row.id).await?;
        let transactions: Vec<Uuid> = matching_transactions(self.db, row, &rules)
            .await?
            .iter()
            .filter_map(|entry| entry.entryable_id)
            .collect();
        if transactions.is_empty() {
            return Ok(false);
        }
        let ordinary: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM transactions WHERE id = ANY($1) AND kind::text <> ALL($2)",
        )
        .bind(&transactions)
        .bind(&TRANSFER_KINDS[..])
        .fetch_one(self.db)
        .await?;
        Ok(ordinary == 0)
    }

    /// Sure's `unclaimed_by_other_series`: a match another series has confirmed as its own payment is
    /// not evidence that this recurring transfer is still running.
    async fn unclaimed_by_other_series(
        &self,
        series: &RecurringTransaction,
        entries: Vec<MatchedRow>,
    ) -> Result<Vec<MatchedRow>, CleanerError> {
        if entries.is_empty() {
            return Ok(entries);
        }
        let ids: Vec<Uuid> = entries.iter().map(|entry| entry.id).collect();
        let claimed: Vec<Uuid> = sqlx::query_scalar(
            "SELECT a.entry_id FROM recurring_allocations a \
               JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
             WHERE a.state = 'confirmed' AND a.entry_id = ANY($1) \
               AND o.recurring_transaction_id <> $2",
        )
        .bind(&ids)
        .bind(series.id)
        .fetch_all(self.db)
        .await?;
        Ok(entries
            .into_iter()
            .filter(|entry| !claimed.contains(&entry.id))
            .collect())
    }

    async fn rules_of(&self, series_id: Uuid) -> Result<Vec<Row>, CleanerError> {
        let mut conn = self.db.acquire().await?;
        Ok(series_create::load_rules(&mut conn, series_id).await?)
    }
}

/// Sure's `matching_transactions`: the entries a series matches, newest first. A recurring transfer
/// matches the outflow entries that a `Transfer` pairs with its destination account. Any other series
/// matches the entries in its amount window and day window, by merchant or by name.
pub async fn matching_transactions(
    db: &Db,
    row: &RecurringTransaction,
    rules: &[Row],
) -> Result<Vec<MatchedRow>, CleanerError> {
    let schedule = Schedule::from_row(row, rules)?;
    let (low, high) = amount_window(row);
    let tolerance = DAY_MATCH_TOLERANCE as i32;

    let candidates: Vec<MatchedRow> = if is_transfer(row) {
        let (Some(account), Some(destination)) = (row.account_id, row.destination_account_id)
        else {
            return Ok(Vec::new());
        };
        let window = Schedule::day_window_sql("$5::int", "$6::int");
        let sql = format!(
            "SELECT entries.id, entries.entryable_id, entries.date FROM entries \
             WHERE entries.account_id = $1 AND entries.entryable_type = 'Transaction' \
               AND entries.currency = $2 AND entries.amount BETWEEN $3 AND $4 \
               AND {window} \
               AND entries.entryable_id IN ( \
                 SELECT t.outflow_transaction_id FROM transfers t \
                 WHERE t.inflow_transaction_id IN ( \
                   SELECT e2.entryable_id FROM entries e2 \
                   WHERE e2.account_id = $7 AND e2.entryable_type = 'Transaction')) \
             ORDER BY entries.date DESC"
        );
        // The SQL text is fixed; only the window's bind placeholders are spliced in.
        sqlx::query_as(AssertSqlSafe(sql))
            .bind(account)
            .bind(&row.currency)
            .bind(low)
            .bind(high)
            .bind(row.expected_day_of_month)
            .bind(tolerance)
            .bind(destination)
            .fetch_all(db)
            .await?
    } else {
        let window = Schedule::day_window_sql("$5::int", "$6::int");
        let sql = format!(
            "SELECT entries.id, entries.entryable_id, entries.date FROM entries \
               JOIN accounts ON accounts.id = entries.account_id \
               LEFT JOIN transactions ON transactions.id = entries.entryable_id \
             WHERE entries.entryable_type = 'Transaction' AND entries.currency = $1 \
               AND entries.amount BETWEEN $2 AND $3 \
               AND {window} \
               AND (($4::uuid IS NOT NULL AND entries.account_id = $4) \
                    OR ($4::uuid IS NULL AND accounts.family_id = $7)) \
               AND (($8::uuid IS NOT NULL AND transactions.merchant_id = $8) \
                    OR ($8::uuid IS NULL AND entries.name = $9)) \
             ORDER BY entries.date DESC"
        );
        // The SQL text is fixed; only the window's bind placeholders are spliced in.
        sqlx::query_as(AssertSqlSafe(sql))
            .bind(&row.currency)
            .bind(low)
            .bind(high)
            .bind(row.account_id)
            .bind(row.expected_day_of_month)
            .bind(tolerance)
            .bind(row.family_id)
            .bind(row.merchant_id)
            .bind(matcher_name(row))
            .fetch_all(db)
            .await?
    };

    let mut matched = Vec::with_capacity(candidates.len());
    for entry in candidates {
        if schedule.matches_day(entry.date)? {
            matched.push(entry);
        }
    }
    Ok(matched)
}

/// The amount window of a series: its observed variance band when one is recorded, else its amount.
fn amount_window(row: &RecurringTransaction) -> (Decimal, Decimal) {
    match (row.expected_amount_min, row.expected_amount_max) {
        (Some(min), Some(max)) if min < max => (min, max),
        _ => (row.amount, row.amount),
    }
}

/// The delete `series_create::destroy` runs, inside the caller's transaction so that the row lock
/// taken by the re-check is the one the delete uses. Mirrored from series_create, replace at merge.
async fn destroy_in(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM recurring_allocations WHERE recurring_occurrence_id IN \
           (SELECT id FROM recurring_occurrences WHERE recurring_transaction_id = $1)",
    )
    .bind(id)
    .execute(&mut **tx)
    .await?;
    for sql in [
        "DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1",
        "DELETE FROM recurring_match_rejections WHERE recurring_transaction_id = $1",
        "DELETE FROM recurring_price_changes WHERE recurring_transaction_id = $1",
        "DELETE FROM recurrence_rules WHERE recurring_transaction_id = $1",
        "DELETE FROM recurring_transactions WHERE id = $1",
    ] {
        sqlx::query(sql).bind(id).execute(&mut **tx).await?;
    }
    Ok(())
}
