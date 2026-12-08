//! `EntryScheduledSyncJob`: a sync on the day a future-dated entry stops being scheduled.
//!
//! Scheduled entries are left out of balance calculations until their date arrives. That usually
//! happens on the next sync, but with automatic syncing off nothing would trigger one on that
//! date, so this job fires once, just after midnight of the entry's date in the family's zone.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use kernel::AppState;
use kernel::db::Db;
use kernel::jobs::{self, JobOptions};
use kernel::models::Family;
use kernel::sync;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::syncer::ENTRY_SCHEDULED_SYNC_JOB;

/// Runs the job: syncs the entry's account, or the given account when the entry is gone.
pub async fn perform(state: &AppState, args: Value) -> anyhow::Result<()> {
    let parse = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .and_then(|text| Uuid::parse_str(text).ok())
    };
    let db = &state.db;

    if let Some(entry_id) = parse("entry_id") {
        let account_id: Option<Uuid> =
            sqlx::query_scalar("SELECT account_id FROM entries WHERE id = $1")
                .bind(entry_id)
                .fetch_optional(db)
                .await?;
        if let Some(account_id) = account_id {
            sync::request(db, account_id, None).await?;
            return Ok(());
        }
    }
    // The representative entry was deleted after the job was scheduled; the other entries on
    // that account and date still need their sync.
    if let Some(account_id) = parse("account_id") {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE id = $1)")
                .bind(account_id)
                .fetch_one(db)
                .await?;
        if exists {
            sync::request(db, account_id, None).await?;
        }
    }
    Ok(())
}

/// A few minutes past midnight of `date` in `zone`, so that the date has definitively rolled
/// over by run time, as a UTC timestamp.
pub fn run_at(date: NaiveDate, zone: Tz) -> NaiveDateTime {
    let midnight = date.and_hms_opt(0, 0, 0).expect("midnight exists");
    let local = zone
        .from_local_datetime(&midnight)
        .earliest()
        .or_else(|| zone.from_local_datetime(&midnight).latest());
    let utc = local.map_or(midnight, |at| at.with_timezone(&Utc).naive_utc());
    utc + Duration::minutes(5)
}

async fn family_of_account(db: &Db, account_id: Uuid) -> sqlx::Result<Option<Family>> {
    sqlx::query_as(
        "SELECT f.* FROM families f JOIN accounts a ON a.family_id = f.id WHERE a.id = $1",
    )
    .bind(account_id)
    .fetch_optional(db)
    .await
}

/// `EntryScheduledSyncJob.schedule_for`: enqueues the job for a future-dated entry. "Future" is
/// judged in the family's zone, where the date may not have arrived although the app's zone has
/// already rolled over. Returns whether a job was enqueued.
pub async fn schedule_for(db: &Db, entry_id: Uuid) -> sqlx::Result<bool> {
    schedule_for_at(db, entry_id, Utc::now()).await
}

/// [`schedule_for`] with an explicit clock.
pub async fn schedule_for_at(db: &Db, entry_id: Uuid, now: DateTime<Utc>) -> sqlx::Result<bool> {
    let entry: Option<(Uuid, Option<NaiveDate>)> =
        sqlx::query_as("SELECT account_id, date FROM entries WHERE id = $1")
            .bind(entry_id)
            .fetch_optional(db)
            .await?;
    let Some((account_id, Some(date))) = entry else {
        return Ok(false);
    };
    schedule(db, entry_id, account_id, date, now).await
}

async fn schedule(
    db: &Db,
    entry_id: Uuid,
    account_id: Uuid,
    date: NaiveDate,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    let Some(family) = family_of_account(db, account_id).await? else {
        return Ok(false);
    };
    if date <= family.local_date(now) {
        return Ok(false);
    }
    jobs::enqueue_with(
        db,
        ENTRY_SCHEDULED_SYNC_JOB,
        &json!({ "entry_id": entry_id, "account_id": account_id }),
        &JobOptions {
            unique_key: None,
            run_at: Some(run_at(date, family.resolved_time_zone())),
        },
    )
    .await?;
    Ok(true)
}

/// `EntryScheduledSyncJob.schedule_for_entries`: the batch variant for paths that write many
/// entries at once (imports, bulk updates), with one job per account and date. Only entries dated
/// from yesterday on can be scheduled in any zone, so older ones are skipped in SQL.
pub async fn schedule_for_entries(db: &Db, entry_ids: &[Uuid]) -> sqlx::Result<usize> {
    schedule_for_entries_at(db, entry_ids, Utc::now()).await
}

/// [`schedule_for_entries`] with an explicit clock.
pub async fn schedule_for_entries_at(
    db: &Db,
    entry_ids: &[Uuid],
    now: DateTime<Utc>,
) -> sqlx::Result<usize> {
    let representatives: Vec<(Uuid, Uuid, NaiveDate)> = sqlx::query_as(
        "SELECT DISTINCT ON (e.account_id, e.date) e.id, e.account_id, e.date FROM entries e \
         WHERE e.id = ANY($1) AND e.date >= $2 ORDER BY e.account_id, e.date, e.id",
    )
    .bind(entry_ids)
    .bind(now.date_naive() - Duration::days(1))
    .fetch_all(db)
    .await?;
    let mut scheduled = 0;
    for (entry_id, account_id, date) in representatives {
        if schedule(db, entry_id, account_id, date, now).await? {
            scheduled += 1;
        }
    }
    Ok(scheduled)
}
