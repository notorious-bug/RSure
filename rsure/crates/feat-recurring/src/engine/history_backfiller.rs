//! WS-23a: history_backfiller (see plan/workstreams/WS-23-recurring-bills.md for the Sure file it ports).
//!
//! Sure's `RecurringTransaction::HistoryBackfiller`: reconstructs past occurrences, lets the matcher
//! close those that real entries anchor, and prunes the open past occurrences nothing paid. Re-runnable
//! by construction.

use chrono::Months;
use kernel::db::Db;
use kernel::models::{RecurrenceRule as Row, RecurringTransaction};
use thiserror::Error;
use uuid::Uuid;

use super::matcher::{Matcher, MatcherError};
use super::occurrence_generator::{Clock, GenerateError, OccurrenceGenerator};
use super::schedule::{Schedule, ScheduleError};

#[derive(Debug, Error)]
pub enum BackfillError {
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
    #[error(transparent)]
    Generate(#[from] GenerateError),
    #[error(transparent)]
    Matcher(#[from] MatcherError),
}

pub struct HistoryBackfiller<'a> {
    db: &'a Db,
    family_id: Uuid,
    clock: Clock,
    months: u32,
    series_scope: Option<Vec<Uuid>>,
}

impl<'a> HistoryBackfiller<'a> {
    /// `months` is how far back the history reaches.
    pub fn new(db: &'a Db, family_id: Uuid, clock: Clock, months: u32) -> Self {
        Self {
            db,
            family_id,
            clock,
            months,
            series_scope: None,
        }
    }

    /// Narrows the generation to these series. The matcher pass stays family-wide, as in Sure.
    pub fn with_series_scope(mut self, series_ids: Vec<Uuid>) -> Self {
        self.series_scope = Some(series_ids);
        self
    }

    /// Sure's `run!`: returns the number of pruned occurrences.
    pub async fn run(&self) -> Result<u64, BackfillError> {
        let from = self
            .clock
            .today
            .checked_sub_months(Months::new(self.months))
            .unwrap_or(self.clock.today);

        let series = self.series().await?;
        let mut conn = self.db.acquire().await?;
        for (row, rules) in &series {
            OccurrenceGenerator::new(row, rules)?
                .backfill(&mut conn, self.clock, from, self.clock.today)
                .await?;
        }
        drop(conn);

        // Family-wide even when the scope narrows generation: exact-tier matching is idempotent and
        // only closes history a real entry anchors.
        Matcher::new(self.db, self.family_id, self.clock)
            .run_backfill()
            .await?;

        self.prune_uncovered_past(&series).await
    }

    /// The series in scope with their rules: the active ones, or the named ones of any status.
    async fn series(&self) -> Result<Vec<(RecurringTransaction, Vec<Row>)>, BackfillError> {
        let rows: Vec<RecurringTransaction> = match &self.series_scope {
            None => {
                sqlx::query_as(
                    "SELECT * FROM recurring_transactions \
                     WHERE family_id = $1 AND status = 'active' ORDER BY created_at, id",
                )
                .bind(self.family_id)
                .fetch_all(self.db)
                .await?
            }
            Some(ids) => {
                sqlx::query_as(
                    "SELECT * FROM recurring_transactions \
                     WHERE family_id = $1 AND id = ANY($2) ORDER BY created_at, id",
                )
                .bind(self.family_id)
                .bind(ids)
                .fetch_all(self.db)
                .await?
            }
        };
        let mut scoped = Vec::with_capacity(rows.len());
        for row in rows {
            let rules = rules_of(self.db, row.id).await?;
            scoped.push((row, rules));
        }
        Ok(scoped)
    }

    /// Sure's `prune_uncovered_past!`: open occurrences before the current cycle that no payment
    /// covers are deleted, not marked missed. Backfill reconstructs what happened, it does not
    /// fabricate debt.
    async fn prune_uncovered_past(
        &self,
        series: &[(RecurringTransaction, Vec<Row>)],
    ) -> Result<u64, BackfillError> {
        let mut pruned = 0;
        for (row, rules) in series {
            let Some(cycle) = Schedule::from_row(row, rules)?.cycle_for(self.clock.today)? else {
                continue;
            };
            let deleted = sqlx::query(
                "DELETE FROM recurring_occurrences o \
                 WHERE o.recurring_transaction_id = $1 AND o.status = 'scheduled' \
                   AND o.due_on < $2 \
                   AND NOT EXISTS (SELECT 1 FROM recurring_allocations a \
                                   WHERE a.recurring_occurrence_id = o.id)",
            )
            .bind(row.id)
            .bind(cycle.start)
            .execute(self.db)
            .await?
            .rows_affected();
            pruned += deleted;
        }
        Ok(pruned)
    }
}

/// The rules of one series, in position order.
async fn rules_of(db: &Db, series_id: Uuid) -> Result<Vec<Row>, BackfillError> {
    let mut conn = db.acquire().await?;
    Ok(super::series_create::load_rules(&mut conn, series_id).await?)
}
