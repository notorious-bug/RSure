//! WS-23a: history_backfiller (see plan/workstreams/WS-23-recurring-bills.md for the Sure file it ports).
//!
//! Sure's `RecurringTransaction::HistoryBackfiller`: reconstructs past occurrences, lets the matcher
//! close those that real entries anchor, and prunes the open past occurrences nothing paid. Re-runnable
//! by construction.

use chrono::{Months, NaiveDate};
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
    as_of: NaiveDate,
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
            as_of: clock.today,
        }
    }

    /// Bounds the prune and the start of the backfill window. A deferred run passes the day its
    /// caller wanted, so a backfill that waited on the family lock deletes no more than an
    /// immediate run would have. Generation and matching still run for today.
    pub fn with_as_of(mut self, as_of: NaiveDate) -> Self {
        self.as_of = as_of;
        self
    }

    /// Narrows the generation to these series. The matcher pass stays family-wide, as in Sure.
    pub fn with_series_scope(mut self, series_ids: Vec<Uuid>) -> Self {
        self.series_scope = Some(series_ids);
        self
    }

    /// Sure's `run!`: returns the number of pruned occurrences.
    pub async fn run(&self) -> Result<u64, BackfillError> {
        let from = self
            .as_of
            .checked_sub_months(Months::new(self.months))
            .unwrap_or(self.as_of);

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
    /// fabricate debt. A declared bill whose first due date is still ahead owes nothing before it,
    /// even inside the current cycle: an anchor after the declaration day is a declared first due
    /// date and keeps bounding every later run (an anchor on or before it may come from the last
    /// payment, and is bounded by the cycle). A bill declared after its schedule ended owes nothing
    /// scheduled before the declaration.
    async fn prune_uncovered_past(
        &self,
        series: &[(RecurringTransaction, Vec<Row>)],
    ) -> Result<u64, BackfillError> {
        let mut pruned = 0;
        for (row, rules) in series {
            let schedule = Schedule::from_row(row, rules)?;
            let cycle_start = schedule.cycle_for(self.as_of)?.map(|cycle| cycle.start);
            let declared_on = row.declared_on;
            let anchor = match (declared_on, row.anchor_date) {
                (Some(declared), Some(anchor)) if row.manual && anchor > declared => Some(anchor),
                _ => None,
            };
            let ended_before_declaration = match declared_on {
                Some(declared) if cycle_start.is_none() => {
                    schedule.first_occurrence_after(declared)?.is_none()
                }
                _ => false,
            };
            if cycle_start.is_none() && anchor.is_none() && !ended_before_declaration {
                continue;
            }
            let deleted = sqlx::query(
                "DELETE FROM recurring_occurrences o \
                 WHERE o.recurring_transaction_id = $1 AND o.status = 'scheduled' \
                   AND NOT EXISTS (SELECT 1 FROM recurring_allocations a \
                                   WHERE a.recurring_occurrence_id = o.id) \
                   AND (($2::date IS NOT NULL AND o.due_on < $2) \
                     OR ($3::date IS NOT NULL AND o.original_due_on < $3) \
                     OR ($4::date IS NOT NULL AND o.original_due_on < $4))",
            )
            .bind(row.id)
            .bind(cycle_start)
            .bind(anchor)
            .bind(if ended_before_declaration {
                declared_on
            } else {
                None
            })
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
