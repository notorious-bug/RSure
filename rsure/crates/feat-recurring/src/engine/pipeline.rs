//! WS-23a: pipeline (see plan/workstreams/WS-23-recurring-bills.md for the Sure file it ports).
//!
//! Sure's `RecurringTransaction::Pipeline`: identify patterns, retire suggestions that became
//! transfers, materialise occurrence windows, repair provider-replaced entries, match payments and
//! detect price changes, all under one family lock shared by every caller.

use kernel::db::{Db, try_advisory_xact_lock_bigint};
use kernel::models::{RecurrenceRule as Row, RecurringTransaction};
use md5::{Digest, Md5};
use sqlx::{Postgres, Transaction};
use thiserror::Error;
use uuid::Uuid;

use super::cleaner::{Cleaner, CleanerError};
use super::history_backfiller::{BackfillError, HistoryBackfiller};
use super::identifier::{Identifier, IdentifierError};
use super::matcher::{Matcher, MatcherError};
use super::occurrence_generator::{Clock, GenerateError, OccurrenceGenerator};
use super::price_change;
use super::schedule::ScheduleError;
use super::series_create;

/// How far back the first run reconstructs history.
pub const FIRST_RUN_BACKFILL_MONTHS: u32 = 6;

#[derive(Debug, Error)]
pub enum PipelineError {
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error(transparent)]
    Identifier(#[from] IdentifierError),
    #[error(transparent)]
    Cleaner(#[from] CleanerError),
    #[error(transparent)]
    Generate(#[from] GenerateError),
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
    #[error(transparent)]
    Matcher(#[from] MatcherError),
    #[error(transparent)]
    Backfill(#[from] BackfillError),
}

pub struct Pipeline<'a> {
    db: &'a Db,
    family_id: Uuid,
    clock: Clock,
}

impl<'a> Pipeline<'a> {
    pub fn new(db: &'a Db, family_id: Uuid, clock: Clock) -> Self {
        Self {
            db,
            family_id,
            clock,
        }
    }

    /// Sure's `run!`: the whole pipeline, in order. Returns the identified pattern count. `backfill`
    /// also reconstructs recent history; user-triggered detection asks for it, background syncs do
    /// not.
    pub async fn run(&self, backfill: bool) -> Result<usize, PipelineError> {
        let mut identifier = Identifier::new(self.db, self.family_id, self.clock);
        let patterns_count = identifier.identify_recurring_patterns().await?;
        Cleaner::new(self.db, self.family_id, self.clock)
            .retire_transfer_suggestions(identifier.claimed_series_ids())
            .await?;

        self.generate_active().await?;

        let mut matcher = Matcher::new(self.db, self.family_id, self.clock);
        matcher.repair_orphans().await?;
        matcher.run().await?;
        price_change::detect(self.db, self.family_id, self.clock.now).await?;

        // Unconditional when asked: the backfiller is idempotent, so re-running it reconstructs
        // nothing twice.
        if backfill {
            HistoryBackfiller::new(
                self.db,
                self.family_id,
                self.clock,
                FIRST_RUN_BACKFILL_MONTHS,
            )
            .run()
            .await?;
        }
        Ok(patterns_count)
    }

    /// Sure's `run_with_lock!`: refuses to stack on another pipeline run. `None` when the family lock
    /// is held elsewhere.
    pub async fn run_with_lock(&self, backfill: bool) -> Result<Option<usize>, PipelineError> {
        let Some(lock) = lock_family(self.db, self.family_id).await? else {
            return Ok(None);
        };
        let count = self.run(backfill).await?;
        lock.commit().await?;
        Ok(Some(count))
    }

    /// Generates the window of every active series, with one rule query for all of them.
    async fn generate_active(&self) -> Result<(), PipelineError> {
        let series: Vec<RecurringTransaction> = sqlx::query_as(
            "SELECT * FROM recurring_transactions \
             WHERE family_id = $1 AND status = 'active' ORDER BY created_at, id",
        )
        .bind(self.family_id)
        .fetch_all(self.db)
        .await?;
        let ids: Vec<Uuid> = series.iter().map(|row| row.id).collect();
        let rules: Vec<Row> = sqlx::query_as(
            "SELECT * FROM recurrence_rules WHERE recurring_transaction_id = ANY($1) \
             ORDER BY recurring_transaction_id, position",
        )
        .bind(&ids)
        .fetch_all(self.db)
        .await?;
        let mut conn = self.db.acquire().await?;
        for row in &series {
            let series_rules: Vec<Row> = rules
                .iter()
                .filter(|rule| rule.recurring_transaction_id == row.id)
                .cloned()
                .collect();
            OccurrenceGenerator::new(row, &series_rules)?
                .generate(&mut conn, self.clock, None)
                .await?;
        }
        Ok(())
    }
}

/// Sure's `reconstruct_history!`: generates one series' current window and backfills its history under
/// the family lock. Returns `false` when another pipeline holds the lock, so the caller can retry.
pub async fn reconstruct_history(
    db: &Db,
    family_id: Uuid,
    series_id: Uuid,
    clock: Clock,
) -> Result<bool, PipelineError> {
    reconstruct_history_as_of(db, family_id, series_id, clock, clock.today).await
}

/// `reconstruct_history!(as_of:)`: as above, with the prune and the backfill window bounded by the day
/// the caller wanted.
pub async fn reconstruct_history_as_of(
    db: &Db,
    family_id: Uuid,
    series_id: Uuid,
    clock: Clock,
    as_of: chrono::NaiveDate,
) -> Result<bool, PipelineError> {
    let Some(lock) = lock_family(db, family_id).await? else {
        return Ok(false);
    };
    let series: Vec<RecurringTransaction> =
        sqlx::query_as("SELECT * FROM recurring_transactions WHERE family_id = $1 AND id = $2")
            .bind(family_id)
            .bind(series_id)
            .fetch_all(db)
            .await?;
    let mut conn = db.acquire().await?;
    for row in &series {
        let rules = series_create::load_rules(&mut conn, row.id).await?;
        OccurrenceGenerator::new(row, &rules)?
            .generate(&mut conn, clock, None)
            .await?;
    }
    drop(conn);
    HistoryBackfiller::new(db, family_id, clock, FIRST_RUN_BACKFILL_MONTHS)
        .with_series_scope(vec![series_id])
        .with_as_of(as_of)
        .run()
        .await?;
    lock.commit().await?;
    Ok(true)
}

/// Takes the family's pipeline lock for the life of the returned transaction. `None` when another run
/// already holds it. Dropping the transaction releases the lock.
pub async fn lock_family(
    db: &Db,
    family_id: Uuid,
) -> sqlx::Result<Option<Transaction<'_, Postgres>>> {
    let mut tx = db.begin().await?;
    if try_advisory_xact_lock_bigint(&mut tx, family_pipeline_lock_key(family_id)).await? {
        Ok(Some(tx))
    } else {
        tx.rollback().await?;
        Ok(None)
    }
}

/// The advisory-lock key of the family's recurring pipeline: Sure's `Pipeline.advisory_lock_key`,
/// `MD5("recurring_transaction_identify:<family>") % 2**31`. The key string predates the class;
/// keeping it byte-identical means an upgraded deploy still serialises against jobs queued by the old
/// build. The low 31 bits of the digest are the low 31 bits of its last four bytes.
pub fn family_pipeline_lock_key(family_id: Uuid) -> i64 {
    let digest = Md5::digest(format!("recurring_transaction_identify:{family_id}").as_bytes());
    let low = u32::from_be_bytes([digest[12], digest[13], digest[14], digest[15]]);
    i64::from(low & 0x7fff_ffff)
}
