//! `Security::HealthChecker` and `SecurityHealthCheckJob`.
//!
//! Each security is checked by asking its provider for the last few days of prices. A check that
//! finds no usable price counts as a failure: the failure count rises, and after
//! [`MAX_CONSECUTIVE_FAILURES`] the security goes offline. Its prices are deleted only when it
//! never had one fetched successfully, since a track record is not bad data just because the
//! provider is unreachable today.
//!
//! Checks run in batches: every never-checked security first, then up to [`DAILY_BATCH_SIZE`]
//! securities whose last check is older than [`HEALTH_CHECK_INTERVAL_DAYS`].

use chrono::{Duration, Utc};
use kernel::db::Db;
use kernel::debug_log::{DebugLog, Level, capture};
use kernel::models::Security;
use rust_decimal::Decimal;
use serde_json::json;
use uuid::Uuid;

use crate::prices::provided::price_data_provider;
use crate::provider::{Price, Providers, SecurityProvider};

/// The job name registered with the kernel's job registry.
pub const JOB: &str = "security_health_check";

/// `Security::HealthChecker::MAX_CONSECUTIVE_FAILURES`.
pub const MAX_CONSECUTIVE_FAILURES: i32 = 5;
/// `Security::HealthChecker::HEALTH_CHECK_INTERVAL` (7 days), in days.
pub const HEALTH_CHECK_INTERVAL_DAYS: i64 = 7;
/// `Security::HealthChecker::DAILY_BATCH_SIZE`: the cap on already-checked securities per run.
pub const DAILY_BATCH_SIZE: i64 = 1000;
/// `Security::HealthChecker::LOOKBACK_DAYS`: how many days back a check asks for prices.
pub const LOOKBACK_DAYS: i64 = 10;

/// Rows loaded per query while walking the never-checked securities (`find_each`'s batch size).
const FIND_EACH_BATCH_SIZE: i64 = 1000;

/// `SecurityHealthCheckJob#perform`: builds the providers from the settings and checks all
/// securities. The job itself is registered and scheduled by the caller.
pub async fn perform(db: &Db) -> anyhow::Result<()> {
    let providers = Providers::from_settings(db).await?;
    check_all(db, &providers).await
}

/// `Security::HealthChecker.check_all`.
pub async fn check_all(db: &Db, providers: &Providers) -> anyhow::Result<()> {
    // Never-checked securities have no daily limit: they are prioritised.
    let mut after = Uuid::nil();
    loop {
        let batch: Vec<Security> = sqlx::query_as(
            "SELECT * FROM securities \
             WHERE kind = 'standard' AND last_health_check_at IS NULL AND id > $1 \
             ORDER BY id LIMIT $2",
        )
        .bind(after)
        .bind(FIND_EACH_BATCH_SIZE)
        .fetch_all(db)
        .await?;
        let Some(last) = batch.last() else { break };
        after = last.id;
        for security in &batch {
            run_check(db, providers, security).await?;
        }
    }

    // Already-checked securities are due after the interval, oldest check first, up to the batch
    // size. Some due securities wait for a later run by design, so that they do not all come due
    // on the same day.
    let due_before = Utc::now().naive_utc() - Duration::days(HEALTH_CHECK_INTERVAL_DAYS);
    let due: Vec<Security> = sqlx::query_as(
        "SELECT * FROM securities \
         WHERE kind = 'standard' AND last_health_check_at <= $1 \
         ORDER BY last_health_check_at ASC LIMIT $2",
    )
    .bind(due_before)
    .bind(DAILY_BATCH_SIZE)
    .fetch_all(db)
    .await?;
    for security in &due {
        run_check(db, providers, security).await?;
    }
    Ok(())
}

/// `Security::HealthChecker#run_check`. A failure inside the check is logged and does not stop the
/// batch. `last_health_check_at` is stamped even then, and when there is no provider, so a skipped
/// security is not queued again the next day.
pub async fn run_check(db: &Db, providers: &Providers, security: &Security) -> anyhow::Result<()> {
    tracing::info!("Running health check for {}", security.ticker);

    if let Err(error) = check(db, providers, security).await {
        tracing::error!(
            "Health check failed for security {}: {error:#}",
            security.id
        );
    }

    sqlx::query(
        "UPDATE securities SET last_health_check_at = $2, updated_at = now() WHERE id = $1",
    )
    .bind(security.id)
    .bind(Utc::now().naive_utc())
    .execute(db)
    .await?;
    Ok(())
}

async fn check(db: &Db, providers: &Providers, security: &Security) -> anyhow::Result<()> {
    // No provider is not a fetch failure. It is either no assigned provider or an assigned one
    // that is disabled, and counting it would overwrite a more specific offline reason.
    let Some(provider) = price_data_provider(providers, security) else {
        return Ok(());
    };

    if latest_provider_price(provider.as_ref(), security)
        .await
        .is_some()
    {
        handle_success(db, security).await
    } else {
        handle_failure(db, security, provider.name()).await
    }
}

/// The price of the most recent close in the lookback window, when the provider answers with one
/// above zero. `None` when the request fails or nothing usable comes back.
async fn latest_provider_price(
    provider: &dyn SecurityProvider,
    security: &Security,
) -> Option<Decimal> {
    let today = Utc::now().date_naive();
    let prices = provider
        .fetch_security_prices(
            &security.ticker,
            security.exchange_operating_mic.as_deref(),
            today - Duration::days(LOOKBACK_DAYS),
            today,
        )
        .await
        .ok()?;
    latest_positive(&prices).map(|price| price.price)
}

/// The usable price with the latest date. On a tie the first one wins, as Ruby's `max_by` does.
fn latest_positive(prices: &[Price]) -> Option<&Price> {
    prices
        .iter()
        .filter(|price| price.price > Decimal::ZERO)
        .fold(None, |latest: Option<&Price>, price| match latest {
            Some(best) if best.date >= price.date => Some(best),
            _ => Some(price),
        })
}

/// `Security::HealthChecker#handle_success`: a successful check clears the failure state and brings
/// the security back online.
async fn handle_success(db: &Db, security: &Security) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE securities SET offline = false, failed_fetch_count = 0, failed_fetch_at = NULL, \
         updated_at = now() WHERE id = $1",
    )
    .bind(security.id)
    .execute(db)
    .await?;
    Ok(())
}

/// `Security::HealthChecker#handle_failure`.
async fn handle_failure(db: &Db, security: &Security, provider_key: &str) -> anyhow::Result<()> {
    let new_count = security.failed_fetch_count.saturating_add(1);

    if new_count > MAX_CONSECUTIVE_FAILURES {
        return convert_to_offline(db, security, provider_key).await;
    }

    let now = Utc::now().naive_utc();
    sqlx::query(
        "UPDATE securities SET failed_fetch_count = $2, failed_fetch_at = $3, updated_at = now() \
         WHERE id = $1",
    )
    .bind(security.id)
    .bind(new_count)
    .bind(now)
    .execute(db)
    .await?;

    capture(
        db,
        DebugLog::new(
            "security_health_check",
            Level::Warn,
            format!("Security health check failed ({new_count}/{MAX_CONSECUTIVE_FAILURES})"),
            "Security::HealthChecker",
        )
        .with_provider_key(provider_key)
        .with_metadata(json!({
            "security_id": security.id,
            "ticker": security.ticker,
            "exchange_operating_mic": security.exchange_operating_mic,
            "failed_fetch_count": new_count,
        })),
    )
    .await;
    Ok(())
}

/// `Security::HealthChecker#convert_to_offline_security!`. The offline flag is what the market data
/// importer reads to skip the security. Prices are deleted only when there was no price history.
async fn convert_to_offline(
    db: &Db,
    security: &Security,
    provider_key: &str,
) -> anyhow::Result<()> {
    let had_price_history: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM security_prices WHERE security_id = $1)")
            .bind(security.id)
            .fetch_one(db)
            .await?;

    let mut tx = db.begin().await?;
    sqlx::query(
        "UPDATE securities SET offline = true, offline_reason = 'health_check_failed', \
         failed_fetch_count = $2, failed_fetch_at = $3, updated_at = now() WHERE id = $1",
    )
    .bind(security.id)
    .bind(MAX_CONSECUTIVE_FAILURES + 1)
    .bind(Utc::now().naive_utc())
    .execute(&mut *tx)
    .await?;
    if !had_price_history {
        sqlx::query("DELETE FROM security_prices WHERE security_id = $1")
            .bind(security.id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;

    let message = if had_price_history {
        format!(
            "Security marked offline after {MAX_CONSECUTIVE_FAILURES} consecutive health check failures; existing price history preserved"
        )
    } else {
        format!(
            "Security marked offline after {MAX_CONSECUTIVE_FAILURES} consecutive health check failures; no prior price history to preserve"
        )
    };
    capture(
        db,
        DebugLog::new(
            "security_health_check",
            Level::Error,
            message,
            "Security::HealthChecker",
        )
        .with_provider_key(provider_key)
        .with_metadata(json!({
            "security_id": security.id,
            "ticker": security.ticker,
            "exchange_operating_mic": security.exchange_operating_mic,
            "had_price_history": had_price_history,
        })),
    )
    .await;
    Ok(())
}
