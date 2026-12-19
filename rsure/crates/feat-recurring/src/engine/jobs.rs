//! WS-23a: the recurring jobs (see plan/workstreams/WS-23-recurring-bills.md for the Sure files they port).
//!
//! `register` is the one entry point `lib.rs` calls. Each job registers through its own
//! `register_*` function, so the other WS-23a jobs can join without touching the generator's code.

use chrono::Utc;
use kernel::AppState;
use kernel::db::Db;
use kernel::jobs::{CronEntry, JobOptions, Registry};
use kernel::models::{Family, RecurrenceRule as Row, RecurringTransaction};
use serde_json::{Value, json};
use uuid::Uuid;

use super::matcher::Matcher;
use super::occurrence_generator::{Clock, OccurrenceGenerator};
use super::pipeline::Pipeline;

pub use super::pipeline::family_pipeline_lock_key;

/// Sure's `GenerateRecurringOccurrencesJob`.
pub const GENERATE_RECURRING_OCCURRENCES_JOB: &str = "GenerateRecurringOccurrencesJob";

/// `config/schedule.yml`: `generate_recurring_occurrences`, daily at 05:30 UTC, before insights.
const GENERATE_CRON_NAME: &str = "generate_recurring_occurrences";
const GENERATE_CRON: &str = "30 5 * * *";

pub fn register(registry: &mut Registry) {
    register_generate(registry);
    register_identify(registry);
    register_backfill(registry);
}

pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    register_matcher_hooks(hooks);
}

/// Matches new and synced entries to due occurrences. A changed entry and a synced family both
/// re-run the family's matcher, as Sure's entry and sync callbacks do.
pub fn register_matcher_hooks(hooks: &mut kernel::hooks::Hooks) {
    hooks.on_entry_changed(
        |state: AppState, event: kernel::hooks::EntryChanged| async move {
            run_matcher_for_family(&state.db, event.family_id).await
        },
    );
    hooks.on_family_synced(
        |state: AppState, event: kernel::hooks::FamilySynced| async move {
            let matched = run_matcher_for_family(&state.db, event.family_id).await;
            // `Family::SyncCompleteEvent` schedules detection after the sync; a failure there
            // is logged and never fails the sync.
            if let Err(error) = schedule_identify(&state.db, event.family_id).await {
                tracing::error!(%error, "recurring transaction identification could not be scheduled");
            }
            matched
        },
    );
}

/// Sure's `Matcher#run!` under the family's pipeline lock. A family whose lock is held by another
/// run is skipped, as `generate_for_family` does.
async fn run_matcher_for_family(db: &Db, family_id: Uuid) -> anyhow::Result<()> {
    let family: Option<Family> = sqlx::query_as("SELECT * FROM families WHERE id = $1")
        .bind(family_id)
        .fetch_optional(db)
        .await?;
    let Some(family) = family else {
        return Ok(());
    };
    if family.recurring_transactions_disabled {
        return Ok(());
    }

    let clock = Clock {
        today: kernel::period::today_in(family.timezone.as_deref().unwrap_or("UTC")),
        now: Utc::now().naive_utc(),
    };

    let mut tx = db.begin().await?;
    if !kernel::db::try_advisory_xact_lock_bigint(&mut tx, family_pipeline_lock_key(family_id))
        .await?
    {
        return Ok(());
    }
    Matcher::new(db, family_id, clock).run().await?;
    tx.commit().await?;
    Ok(())
}

pub fn register_generate(registry: &mut Registry) {
    registry.register(
        GENERATE_RECURRING_OCCURRENCES_JOB,
        |state: AppState, args: Value| async move { perform(&state.db, &args).await },
    );
    // The expression is a constant; a test checks the entry is registered.
    if let Ok(entry) = CronEntry::new(
        GENERATE_CRON_NAME,
        GENERATE_CRON,
        GENERATE_RECURRING_OCCURRENCES_JOB,
    ) {
        registry.cron(entry);
    }
}

/// Sure's `GenerateRecurringOccurrencesJob#perform`. Without a `family_id` it fans out one job per
/// family that has recurring transactions enabled; with one it generates that family's series.
pub async fn perform(db: &Db, args: &Value) -> anyhow::Result<()> {
    match args.get("family_id").and_then(Value::as_str) {
        None => fan_out(db).await,
        Some(text) => generate_for_family(db, text.parse()?).await,
    }
}

async fn fan_out(db: &Db) -> anyhow::Result<()> {
    let family_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM families WHERE NOT recurring_transactions_disabled ORDER BY id",
    )
    .fetch_all(db)
    .await?;
    for family_id in family_ids {
        kernel::jobs::enqueue_with(
            db,
            GENERATE_RECURRING_OCCURRENCES_JOB,
            &json!({ "family_id": family_id }),
            &JobOptions {
                unique_key: Some(format!("{GENERATE_RECURRING_OCCURRENCES_JOB}:{family_id}")),
                run_at: None,
            },
        )
        .await?;
    }
    Ok(())
}

/// Sure's `generate_for_family`: under the family's pipeline lock, every active series generates
/// its window. A family whose lock is held by another run is skipped, as Sure does.
async fn generate_for_family(db: &Db, family_id: Uuid) -> anyhow::Result<()> {
    let family: Option<Family> = sqlx::query_as("SELECT * FROM families WHERE id = $1")
        .bind(family_id)
        .fetch_optional(db)
        .await?;
    let Some(family) = family else {
        return Ok(());
    };
    if family.recurring_transactions_disabled {
        return Ok(());
    }

    let clock = Clock {
        today: kernel::period::today_in(family.timezone.as_deref().unwrap_or("UTC")),
        now: Utc::now().naive_utc(),
    };

    let mut tx = db.begin().await?;
    if !kernel::db::try_advisory_xact_lock_bigint(&mut tx, family_pipeline_lock_key(family_id))
        .await?
    {
        return Ok(());
    }

    let series: Vec<RecurringTransaction> = sqlx::query_as(
        "SELECT * FROM recurring_transactions WHERE family_id = $1 AND status = 'active' ORDER BY id",
    )
    .bind(family_id)
    .fetch_all(&mut *tx)
    .await?;
    let series_ids: Vec<Uuid> = series.iter().map(|row| row.id).collect();
    // One query for every series' rules, not one per series.
    let rules: Vec<Row> = sqlx::query_as(
        "SELECT * FROM recurrence_rules WHERE recurring_transaction_id = ANY($1) \
         ORDER BY recurring_transaction_id, position",
    )
    .bind(&series_ids)
    .fetch_all(&mut *tx)
    .await?;

    for row in &series {
        let series_rules: Vec<Row> = rules
            .iter()
            .filter(|rule| rule.recurring_transaction_id == row.id)
            .cloned()
            .collect();
        OccurrenceGenerator::new(row, &series_rules)?
            .generate(&mut tx, clock, None)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Sure's `IdentifyRecurringTransactionsJob`.
pub const IDENTIFY_RECURRING_TRANSACTIONS_JOB: &str = "IdentifyRecurringTransactionsJob";

/// Sure's `DEBOUNCE_DELAY`: detection waits this long after the last change it reacts to.
const IDENTIFY_DEBOUNCE_SECONDS: i64 = 30;

/// Sure's `BackfillRecurringHistoryJob`.
pub const BACKFILL_RECURRING_HISTORY_JOB: &str = "BackfillRecurringHistoryJob";

pub fn register_identify(registry: &mut Registry) {
    registry.register(
        IDENTIFY_RECURRING_TRANSACTIONS_JOB,
        |state: AppState, args: Value| async move { identify_perform(&state.db, &args).await },
    );
}

pub fn register_backfill(registry: &mut Registry) {
    registry.register(
        BACKFILL_RECURRING_HISTORY_JOB,
        |state: AppState, args: Value| async move { backfill_perform(&state.db, &args).await },
    );
}

/// Sure's `IdentifyRecurringTransactionsJob#perform`: runs the whole pipeline for a family once its
/// syncs are done. A run holding the family lock makes this retry rather than drop the work.
pub async fn identify_perform(db: &Db, args: &Value) -> anyhow::Result<()> {
    let family_id: Uuid = args
        .get("family_id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("family_id is required"))?
        .parse()?;
    let Some(family) = load_family(db, family_id).await? else {
        return Ok(());
    };
    if family.recurring_transactions_disabled {
        return Ok(());
    }
    // The last sync to finish triggers detection, so an incomplete one leaves the work to it.
    if kernel::models::SyncRecord::any_incomplete_for_family(db, family_id).await? {
        return Ok(());
    }

    let clock = clock_for(&family);
    let ran = Pipeline::new(db, family_id, clock)
        .run_with_lock(false)
        .await?;
    if ran.is_none() {
        anyhow::bail!("family pipeline lock is held; retry");
    }
    Ok(())
}

/// Sure's `IdentifyRecurringTransactionsJob.schedule_for`. Enqueued with a unique key and a delay: one
/// pending run per family, which reads the data as it is when it runs.
pub async fn schedule_identify(db: &Db, family_id: Uuid) -> anyhow::Result<()> {
    let family: Option<Family> = load_family(db, family_id).await?;
    if family.is_none_or(|family| family.recurring_transactions_disabled) {
        return Ok(());
    }
    let run_at = Utc::now().naive_utc() + chrono::Duration::seconds(IDENTIFY_DEBOUNCE_SECONDS);
    kernel::jobs::enqueue_with(
        db,
        IDENTIFY_RECURRING_TRANSACTIONS_JOB,
        &json!({ "family_id": family_id }),
        &JobOptions {
            unique_key: Some(format!("recurring_transaction_identify:{family_id}")),
            run_at: Some(run_at),
        },
    )
    .await?;
    Ok(())
}

/// Sure's `BackfillRecurringHistoryJob#perform`: reconstructs one bill's past payments. A series that
/// is no longer active is left alone, and a held family lock makes the job retry.
pub async fn backfill_perform(db: &Db, args: &Value) -> anyhow::Result<()> {
    let series_id: Uuid = args
        .get("series_id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("series_id is required"))?
        .parse()?;
    let series: Option<RecurringTransaction> =
        sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1 AND status = 'active'")
            .bind(series_id)
            .fetch_optional(db)
            .await?;
    let Some(series) = series else {
        return Ok(());
    };
    let Some(family) = load_family(db, series.family_id).await? else {
        return Ok(());
    };
    if family.recurring_transactions_disabled {
        return Ok(());
    }
    let clock = clock_for(&family);
    // The day the bill was activated or declared; jobs queued without one run for today.
    let as_of = args
        .get("as_of")
        .and_then(Value::as_str)
        .and_then(|text| text.parse::<chrono::NaiveDate>().ok())
        .unwrap_or(clock.today);
    if !super::pipeline::reconstruct_history_as_of(db, series.family_id, series_id, clock, as_of)
        .await?
    {
        anyhow::bail!("family pipeline lock is held; retry");
    }
    Ok(())
}

async fn load_family(db: &Db, family_id: Uuid) -> sqlx::Result<Option<Family>> {
    sqlx::query_as("SELECT * FROM families WHERE id = $1")
        .bind(family_id)
        .fetch_optional(db)
        .await
}

/// The family's today and the real time, the clock every write of a run uses.
fn clock_for(family: &Family) -> Clock {
    Clock {
        today: kernel::period::today_in(family.timezone.as_deref().unwrap_or("UTC")),
        now: Utc::now().naive_utc(),
    }
}
