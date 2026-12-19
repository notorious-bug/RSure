//! The market data jobs and the account-sync hook: `ImportMarketDataJob`, the schedule job,
//! `MarketDataResetJob`, `SecurityHealthCheckJob` and the balance refresh job's entry point.

use std::collections::BTreeMap;
use std::future::Future;

use anyhow::{Context, bail};
use chrono::Utc;
use chrono_tz::America::New_York;
use kernel::AppState;
use kernel::db::Db;
use kernel::debug_log::{DebugLog, Level, capture};
use kernel::hooks::{Hooks, MarketDataRequest};
use kernel::jobs::{CronEntry, Enqueued, JobOptions, Registry, enqueue_with};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::exchange_rates::balance_refresh::{self, StoredRate};
use crate::importer::{
    AccountMarketDataImporter, MarketDataImporter, Mode, RatePair, end_date, price_data_provider,
    price_sources, today,
};
use crate::prices::import_windows::Window;
use crate::provider::Providers;
use crate::scheduler;

/// `MarketDataResetJob`'s job name.
pub const RESET_JOB: &str = "market_data_reset";
/// The unique key of a queued reset: at most one reset is pending at a time.
pub const RESET_GUARD_KEY: &str = "market_data_reset_job:enqueued";
/// `MarketDataResetJob::ADVISORY_LOCK_KEY`: Sure's `Digest::MD5.hexdigest("MarketDataResetJob")`
/// read as hex, modulo 2**62. Sure and RSure hold the same lock for a reset.
const RESET_LOCK_KEY: i64 = 1_549_865_777_575_302_297;
/// `SecurityHealthCheckJob`'s job name.
pub const SECURITY_HEALTH_CHECK_JOB: &str = "security_health_check";
/// PostgreSQL's `deadlock_detected`.
const DEADLOCK_DETECTED: &str = "40P01";

/// The outcome of [`enqueue_reset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetEnqueue {
    Queued,
    /// A reset is already queued or running.
    AlreadyQueued,
    /// The reset could not be queued; the error is logged.
    Failed,
}

pub fn register(registry: &mut Registry) {
    registry.register(scheduler::JOB_NAME, |state, args| async move {
        import_market_data(&state, args).await
    });
    registry.register(scheduler::SCHEDULE_JOB, |state, _args| async move {
        schedule_job(&state).await
    });
    registry.register(balance_refresh::JOB, |state, args| async move {
        balance_refresh_job(&state, args).await
    });
    registry.register(
        RESET_JOB,
        |state, _args| async move { reset_job(&state).await },
    );
    register_security_health_check(registry);

    registry.cron(
        CronEntry::new(
            scheduler::SCHEDULE_JOB,
            "* * * * *",
            scheduler::SCHEDULE_JOB,
        )
        .expect("every minute is a valid cron expression"),
    );
}

pub fn register_hooks(hooks: &mut Hooks) {
    hooks.set_market_data_importer(|state, request| async move {
        import_account_market_data(&state, request).await
    });
}

/// `SecurityHealthCheckJob` and `run_security_health_checks` (02:00 on weekdays in New York). The
/// job's body, `Security::HealthChecker`, is ported separately; this registers the name and the
/// schedule, and the handler does nothing until the body is wired in.
fn register_security_health_check(registry: &mut Registry) {
    registry.register(SECURITY_HEALTH_CHECK_JOB, |_state, _args| async {
        Ok::<(), anyhow::Error>(())
    });
    registry.cron(
        CronEntry::new(
            "run_security_health_checks",
            "0 2 * * 1-5",
            SECURITY_HEALTH_CHECK_JOB,
        )
        .expect("a weekday 02:00 cron expression is valid")
        .in_zone(New_York),
    );
}

/// `ImportMarketDataJob#perform` with the arguments the schedule queues. Sure's development guard
/// is not ported.
async fn import_market_data(state: &AppState, args: Value) -> anyhow::Result<()> {
    let mode = match args.get("mode") {
        None | Some(Value::Null) => Mode::Full,
        Some(Value::String(text)) => Mode::parse(text)?,
        Some(other) => bail!("market data mode must be a string, got {other}"),
    };
    let clear_cache = args
        .get("clear_cache")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let providers = Providers::from_settings(&state.db).await?;
    MarketDataImporter::new(mode, clear_cache)
        .import_all(&state.db, &providers)
        .await
}

async fn schedule_job(state: &AppState) -> anyhow::Result<()> {
    if let Err(error) = scheduler::run_schedule(&state.db, Utc::now()).await {
        scheduler::capture_sync_failure(&state.db, &error, "market_data_schedule job").await;
        return Err(error);
    }
    Ok(())
}

/// `ExchangeRateBalanceRefreshJob`: the job's argument is the list of rates the write stored.
async fn balance_refresh_job(state: &AppState, args: Value) -> anyhow::Result<()> {
    let rates: Vec<StoredRate> = serde_json::from_value(args)
        .context("the balance refresh arguments are a list of stored rates")?;
    balance_refresh::schedule(&state.db, &rates).await
}

/// The account-sync hook: `Account::Syncer#import_market_data` imports the account's rates and prices.
async fn import_account_market_data(
    state: &AppState,
    request: MarketDataRequest,
) -> anyhow::Result<()> {
    let Some(importer) = AccountMarketDataImporter::load(&state.db, request.account_id).await?
    else {
        return Ok(());
    };
    let providers = Providers::from_settings(&state.db).await?;
    importer.import_all(&state.db, &providers).await
}

/// `MarketDataResetJob.enqueue_once`: queues a reset unless one is queued or running, so a second
/// click does not delete and re-import everything again. A failure is logged and reported as
/// [`ResetEnqueue::Failed`].
pub async fn enqueue_reset(db: &Db) -> anyhow::Result<ResetEnqueue> {
    match try_enqueue_reset(db).await {
        Ok(outcome) => Ok(outcome),
        Err(error) => {
            tracing::error!("MarketDataResetJob could not be queued: {error:#}");
            Ok(ResetEnqueue::Failed)
        }
    }
}

async fn try_enqueue_reset(db: &Db) -> anyhow::Result<ResetEnqueue> {
    // The reset row is the guard: it stays pending or running until the reset has finished, and
    // a deadlock retry keeps it pending.
    let busy: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM rsure_jobs WHERE name = $1 AND state IN ('pending', 'running'))",
    )
    .bind(RESET_JOB)
    .fetch_one(db)
    .await?;
    if busy {
        return Ok(ResetEnqueue::AlreadyQueued);
    }
    let options = JobOptions {
        unique_key: Some(RESET_GUARD_KEY.to_string()),
        run_at: None,
    };
    Ok(
        match enqueue_with(db, RESET_JOB, &json!({}), &options).await? {
            Enqueued::Queued(_) => ResetEnqueue::Queued,
            Enqueued::AlreadyPending => ResetEnqueue::AlreadyQueued,
        },
    )
}

/// The handler of the reset job. Only a deadlock is returned as an error, so the job is retried;
/// the freshly deleted data is never deleted again by a retry of a finished import. Any other
/// failure is logged and the job is not retried.
async fn reset_job(state: &AppState) -> anyhow::Result<()> {
    let result = match Providers::from_settings(&state.db).await {
        Ok(providers) => perform_reset(&state.db, &providers).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(_) => Ok(()),
        Err(error) if is_deadlock(&error) => Err(error),
        Err(error) => {
            tracing::error!("MarketDataResetJob failed: {error:#}");
            capture(
                &state.db,
                DebugLog::new(
                    "market_data",
                    Level::Error,
                    "Market data reset failed",
                    "MarketDataResetJob",
                )
                .with_metadata(json!({ "error_message": format!("{error:#}") })),
            )
            .await;
            Ok(())
        }
    }
}

/// `MarketDataResetJob#perform`: deletes the data the import requests, re-imports it and syncs
/// every account. Runs only when no other reset holds the advisory lock; returns `false` then.
pub async fn perform_reset(db: &Db, providers: &Providers) -> anyhow::Result<bool> {
    // The lock is a session lock on one connection, held for the whole reset.
    let mut connection = db.acquire().await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(RESET_LOCK_KEY)
        .fetch_one(&mut *connection)
        .await?;
    if !locked {
        tracing::warn!("MarketDataResetJob skipped: another reset is running");
        return Ok(false);
    }

    let result = reset_market_data(db, providers).await;
    let unlocked = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(RESET_LOCK_KEY)
        .execute(&mut *connection)
        .await;
    if unlocked.is_err() {
        // Closing the connection releases the lock; a pooled connection would keep it.
        drop(connection.detach());
    }
    result?;
    unlocked?;
    Ok(true)
}

async fn reset_market_data(db: &Db, providers: &Providers) -> anyhow::Result<()> {
    // clear_cache ignores the stored coverage, so each provider is asked for the whole window again.
    let importer = MarketDataImporter::new(Mode::Full, true);
    let windows = importer.required_security_price_windows(db).await?;
    let pairs = importer.required_exchange_rate_pairs(db).await?;

    delete_security_prices(db, providers, &windows).await?;
    delete_exchange_rates(db, providers, &pairs).await?;

    // Each kind is imported on its own, so a failure in one leaves the other in place.
    import_step(
        db,
        "security_prices",
        importer.import_security_prices(db, providers),
    )
    .await;
    import_step(
        db,
        "exchange_rates",
        importer.import_exchange_rates(db, providers),
    )
    .await;

    // The account syncs fetch whatever is still missing and rebuild balances and holdings.
    sync_every_account(db).await
}

/// Deletes only the prices the import fetches again: the windows, clamped to how far back the
/// provider reaches. Offline securities keep theirs.
async fn delete_security_prices(
    db: &Db,
    providers: &Providers,
    windows: &BTreeMap<Uuid, Window>,
) -> anyhow::Result<()> {
    let ids: Vec<Uuid> = windows.keys().copied().collect();
    for source in price_sources(db, &ids).await? {
        let Some(provider) = price_data_provider(providers, &source) else {
            continue;
        };
        let window = windows[&source.id];
        let start_date = history_start(window.start_date, provider.max_history_days());
        if start_date > window.end_date {
            continue;
        }
        sqlx::query(
            "DELETE FROM security_prices WHERE security_id = $1 AND date BETWEEN $2 AND $3",
        )
        .bind(source.id)
        .bind(start_date)
        .bind(window.end_date)
        .execute(db)
        .await?;
    }
    Ok(())
}

/// Deletes only the rates the import fetches again, clamped to the provider's history.
async fn delete_exchange_rates(
    db: &Db,
    providers: &Providers,
    pairs: &[RatePair],
) -> anyhow::Result<()> {
    let Some(provider) = providers.exchange_rates.as_ref() else {
        return Ok(());
    };
    let end_date = end_date();
    for pair in pairs {
        let start_date = history_start(pair.start_date, provider.max_history_days());
        if start_date > end_date {
            continue;
        }
        sqlx::query(
            "DELETE FROM exchange_rates \
             WHERE from_currency = $1 AND to_currency = $2 AND date BETWEEN $3 AND $4",
        )
        .bind(&pair.source)
        .bind(&pair.target)
        .bind(start_date)
        .bind(end_date)
        .execute(db)
        .await?;
    }
    Ok(())
}

/// A provider with a limited history (or none) cannot restore older rows, so those are kept.
fn history_start(
    start_date: chrono::NaiveDate,
    max_history_days: Option<i64>,
) -> chrono::NaiveDate {
    match max_history_days {
        None => start_date,
        Some(days) => start_date.max(today() - chrono::Duration::days(days)),
    }
}

/// A failed import must not stop the account syncs: they fetch whatever is still missing.
async fn import_step(db: &Db, step: &str, import: impl Future<Output = anyhow::Result<()>>) {
    let Err(error) = import.await else {
        return;
    };
    tracing::error!("MarketDataResetJob {step} import failed: {error:#}");
    capture(
        db,
        DebugLog::new(
            "market_data",
            Level::Error,
            "Market data re-import after reset failed; continuing with account syncs",
            "MarketDataResetJob",
        )
        .with_metadata(json!({ "step": step, "error_message": format!("{error:#}") })),
    )
    .await;
}

async fn sync_every_account(db: &Db) -> anyhow::Result<()> {
    let account_ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM accounts ORDER BY id")
        .fetch_all(db)
        .await?;
    for account_id in account_ids {
        if let Err(error) = kernel::sync::request(db, account_id, None).await {
            tracing::error!("MarketDataResetJob failed to sync account {account_id}: {error}");
        }
    }
    Ok(())
}

fn is_deadlock(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<sqlx::Error>()
            .and_then(|error| error.as_database_error())
            .and_then(|error| error.code())
            .is_some_and(|code| code == DEADLOCK_DETECTED)
    })
}
