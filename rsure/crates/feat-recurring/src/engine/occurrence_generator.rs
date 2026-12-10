//! WS-23a: Sure's `RecurringTransaction::OccurrenceGenerator` (app/models/recurring_transaction/occurrence_generator.rb).
//!
//! Materializes [`Schedule`] output into `recurring_occurrences` rows. Idempotent: rows are keyed
//! on (series, original_due_on), so a run only adds the missing ones. Only scheduled,
//! allocation-free rows are ever deleted, and only ones not yet due, except the date a one-payment
//! plan was moved off. Anything closed or carrying a payment is history and stays.
//!
//! Callers pass a loaded series and its rules; nothing here reads the clock. The series model's
//! callbacks are the functions [`after_create`], [`after_schedule_change`] and
//! [`schedule_shape_changed`] (Sure's `after_commit` hooks).

use std::collections::HashSet;

use chrono::{Duration, NaiveDate, NaiveDateTime};
use kernel::models::{
    BillType, EndMode, RecurrenceRule as Row, RecurringStatus, RecurringTransaction,
};
use sqlx::PgConnection;
use thiserror::Error;

use super::schedule::{Schedule, ScheduleError};

/// How far past today the rolling window is materialized by default.
pub const HORIZON_DAYS: i64 = 90;

/// What Sure reads from `Date.current` and `Time.current`, passed in so the engine stays pure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    /// The family's today (`Date.current`).
    pub today: NaiveDate,
    /// Written to `created_at` and `updated_at`.
    pub now: NaiveDateTime,
}

#[derive(Debug, Error)]
pub enum GenerateError {
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
}

/// Generates the occurrence rows of one series. Build it from a loaded series and its rules.
pub struct OccurrenceGenerator<'a> {
    series: &'a RecurringTransaction,
    schedule: Schedule,
}

impl<'a> OccurrenceGenerator<'a> {
    pub fn new(series: &'a RecurringTransaction, rules: &[Row]) -> Result<Self, GenerateError> {
        let schedule = Schedule::from_row(series, rules)?;
        Ok(Self { series, schedule })
    }

    /// Sure's `generate!`: from the start of the current cycle, through a horizon always long
    /// enough to include the next occurrence even on annual cadences. Returns the rows inserted.
    pub async fn generate(
        &self,
        conn: &mut PgConnection,
        clock: Clock,
        through: Option<NaiveDate>,
    ) -> Result<u64, GenerateError> {
        if self.series.status != RecurringStatus::Active {
            return Ok(0);
        }
        let today = clock.today;
        let mut from = self
            .schedule
            .cycle_for(today)?
            .map_or(today, |cycle| cycle.start);

        // A declared bill's anchor is its first obligation, so the cycle lookback must not
        // fabricate a previous-cycle debt. Auto-detected series keep the cycle start.
        if self.series.manual
            && let Some(anchor) = self.series.anchor_date
        {
            from = from.max(anchor);
        }

        // A one-payment plan's only date can already be past; the clamp above would drop it.
        if self.is_single_payment()
            && let Some(anchor) = self.series.anchor_date
        {
            from = from.min(anchor);
        }

        let through = match through {
            Some(through) => through,
            None => self.default_horizon(today)?,
        };
        self.upsert_window(conn, clock, from, through).await
    }

    /// Sure's `regenerate_future!`, run after a schedule edit: drops the re-generatable future and
    /// rebuilds it under the new rules. `previous` is the series as it was before the save, which
    /// tells a moved one-payment plan apart. Run it in the same transaction as the schedule write.
    pub async fn regenerate_future(
        &self,
        conn: &mut PgConnection,
        clock: Clock,
        through: Option<NaiveDate>,
        previous: Option<&RecurringTransaction>,
    ) -> Result<u64, GenerateError> {
        let moved_from = self.single_payment_moved_from(previous);
        sqlx::query(
            "DELETE FROM recurring_occurrences o \
             WHERE o.family_id = $1 AND o.recurring_transaction_id = $2 \
               AND o.status = 'scheduled' \
               AND NOT EXISTS (SELECT 1 FROM recurring_allocations a WHERE a.recurring_occurrence_id = o.id) \
               AND (o.due_on >= $3 OR ($4::date IS NOT NULL AND o.original_due_on = $4))",
        )
        .bind(self.series.family_id)
        .bind(self.series.id)
        .bind(clock.today)
        .bind(moved_from)
        .execute(&mut *conn)
        .await?;

        self.generate(conn, clock, through).await
    }

    /// Sure's `backfill!`: materializes a past window. The caller decides what happens to
    /// uncovered past occurrences; this only creates rows.
    pub async fn backfill(
        &self,
        conn: &mut PgConnection,
        clock: Clock,
        from: NaiveDate,
        through: NaiveDate,
    ) -> Result<u64, GenerateError> {
        if self.series.status != RecurringStatus::Active {
            return Ok(0);
        }
        self.upsert_window(conn, clock, from, through).await
    }

    fn is_single_payment(&self) -> bool {
        single_payment(self.series.end_mode, self.series.end_after_count)
    }

    /// The date a one-payment plan was just moved off, whose row the new date replaces even when
    /// it is past. Converting a repeating bill to Once is not a move: the previous row was not a
    /// single payment, so nothing is returned.
    fn single_payment_moved_from(
        &self,
        previous: Option<&RecurringTransaction>,
    ) -> Option<NaiveDate> {
        let previous = previous?;
        if !self.is_single_payment() || previous.anchor_date == self.series.anchor_date {
            return None;
        }
        if !single_payment(previous.end_mode, previous.end_after_count) {
            return None;
        }
        previous.anchor_date
    }

    fn default_horizon(&self, today: NaiveDate) -> Result<NaiveDate, ScheduleError> {
        let mut latest = today + Duration::days(HORIZON_DAYS);
        if let Some(next_due) = self.schedule.first_occurrence_after(today)? {
            latest = latest.max(next_due);
        }

        // A finite plan materializes whole: an installment run is bounded by definition, and
        // seeing all N payments (and the end) is the point.
        if self.series.end_mode == EndMode::AfterCount
            && let Some(count) = self.series.end_after_count
        {
            let cycle_days = (365.25 / self.schedule.occurrences_per_year()).ceil() as i64;
            let anchor = self.series.anchor_date.unwrap_or(today);
            let plan_end = anchor + Duration::days(cycle_days * (i64::from(count) + 1));
            latest = latest.max(plan_end);
        }
        Ok(latest)
    }

    async fn upsert_window(
        &self,
        conn: &mut PgConnection,
        clock: Clock,
        from: NaiveDate,
        through: NaiveDate,
    ) -> Result<u64, GenerateError> {
        let pairs = self.schedule.occurrence_pairs_between(from, through)?;
        let stood_in = self.stood_in_for(&mut *conn, from, through).await?;
        let (originals, dues): (Vec<NaiveDate>, Vec<NaiveDate>) = pairs
            .into_iter()
            .filter(|pair| !stood_in.contains(&pair.original_due_on))
            .map(|pair| (pair.original_due_on, pair.due_on))
            .unzip();
        if originals.is_empty() {
            return Ok(0);
        }

        let inserted = sqlx::query(
            "INSERT INTO recurring_occurrences \
               (recurring_transaction_id, family_id, original_due_on, due_on, currency, status, created_at, updated_at) \
             SELECT $1, $2, t.original_due_on, t.due_on, $3, 'scheduled', $4, $4 \
             FROM UNNEST($5::date[], $6::date[]) AS t(original_due_on, due_on) \
             ON CONFLICT (recurring_transaction_id, original_due_on) DO NOTHING",
        )
        .bind(self.series.id)
        .bind(self.series.family_id)
        .bind(&self.series.currency)
        .bind(clock.now)
        .bind(&originals)
        .bind(&dues)
        .execute(conn)
        .await?;
        Ok(inserted.rows_affected())
    }

    /// Rows a schedule edit kept from the previous rule are paid or past-due occurrences the
    /// current schedule no longer produces. Each already is its cycle, so a new occurrence beside
    /// one would be a second row for the same cycle. Each kept row stands in for ONE occurrence:
    /// the nearest within half a cycle, so the other day of a close semimonthly pair still
    /// generates. A row the current schedule produces never counts.
    ///
    /// Returns the original_due_ons of the occurrences stood in for.
    async fn stood_in_for(
        &self,
        conn: &mut PgConnection,
        from: NaiveDate,
        through: NaiveDate,
    ) -> Result<HashSet<NaiveDate>, GenerateError> {
        // A Once bill is a date the user chose. Rows kept from an earlier schedule are other
        // obligations, not stand-ins for it. A one-payment installment has no such date to
        // protect, so its kept row still stands in for the occurrence it was.
        if self.is_single_payment() && self.series.bill_type != BillType::Installment {
            return Ok(HashSet::new());
        }

        let reach = self.half_cycle();
        let nearby = self.schedule.occurrence_pairs_between(
            from - Duration::days(reach),
            through + Duration::days(reach),
        )?;
        let current: HashSet<NaiveDate> = nearby.iter().map(|pair| pair.original_due_on).collect();

        let rows: Vec<(NaiveDate, NaiveDate)> = sqlx::query_as(
            "SELECT original_due_on, due_on FROM recurring_occurrences \
             WHERE family_id = $1 AND recurring_transaction_id = $2 AND due_on BETWEEN $3 AND $4",
        )
        .bind(self.series.family_id)
        .bind(self.series.id)
        .bind(from - Duration::days(reach))
        .bind(through + Duration::days(reach))
        .fetch_all(conn)
        .await?;

        Ok(rows
            .into_iter()
            .filter(|(original_due_on, _)| !current.contains(original_due_on))
            .filter_map(|(_, due_on)| {
                nearby
                    .iter()
                    .filter(|pair| (due_on - pair.due_on).num_days().abs() <= reach)
                    .min_by_key(|pair| ((due_on - pair.due_on).num_days().abs(), pair.due_on))
                    .map(|pair| pair.original_due_on)
            })
            .collect())
    }

    /// Just under half the cycle length, as the matcher's window, so generation and matching agree
    /// on a cycle's reach.
    fn half_cycle(&self) -> i64 {
        let cycle_days = (365.25 / self.schedule.occurrences_per_year()).floor() as i64;
        (cycle_days - 1).div_euclid(2).max(1)
    }
}

fn single_payment(end_mode: EndMode, end_after_count: Option<i32>) -> bool {
    end_mode == EndMode::AfterCount && end_after_count == Some(1)
}

/// Sure's `after_commit :generate_occurrences, on: :create`.
pub async fn after_create(
    conn: &mut PgConnection,
    series: &RecurringTransaction,
    rules: &[Row],
    clock: Clock,
) -> Result<u64, GenerateError> {
    OccurrenceGenerator::new(series, rules)?
        .generate(conn, clock, None)
        .await
}

/// Sure's `after_commit :regenerate_future_occurrences, on: :update, if: :schedule_shape_changed?`.
/// `previous` is the series before the save and `series` the saved one.
pub async fn after_schedule_change(
    conn: &mut PgConnection,
    previous: &RecurringTransaction,
    series: &RecurringTransaction,
    rules: &[Row],
    clock: Clock,
) -> Result<u64, GenerateError> {
    OccurrenceGenerator::new(series, rules)?
        .regenerate_future(conn, clock, None, Some(previous))
        .await
}

/// Sure's `schedule_shape_changed?`: whether a save changed a column that reshapes the occurrence
/// stream, or rewrote the rules (`rules_rewritten`, set by the preset logic).
pub fn schedule_shape_changed(
    previous: &RecurringTransaction,
    current: &RecurringTransaction,
    rules_rewritten: bool,
) -> bool {
    rules_rewritten
        || previous.expected_day_of_month != current.expected_day_of_month
        || previous.anchor_date != current.anchor_date
        || previous.end_mode != current.end_mode
        || previous.end_on != current.end_on
        || previous.end_after_count != current.end_after_count
        || previous.weekend_adjust != current.weekend_adjust
        || previous.status != current.status
        || previous.currency != current.currency
}
