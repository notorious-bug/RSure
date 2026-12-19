//! `ExchangeRate.find_or_fetch_rate`: the stored rate, else a recent one, else the provider's.
//! Conversions read stored rates through `kernel::fx`; this is the one path that may fetch.

use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime, TimeDelta, Utc};
use kernel::db::Db;
use kernel::fx::{NEAREST_RATE_LOOKBACK_DAYS, valid_rate};
use kernel::models::ExchangeRatePair;
use rust_decimal::Decimal;
use serde_json::json;

use super::balance_refresh::{self, StoredRate};
use super::usd_cross::UsdCross;
use crate::cache;
use crate::provider::{Providers, Rate};

/// Set for a minute after the keyless fallback was unreachable, so later fail-fast lookups skip
/// it (`ExchangeRate::Provided::FALLBACK_DOWN_KEY`).
pub const FALLBACK_DOWN_KEY: &str = "exchange_rate:fallback_frankfurter_down";

const FALLBACK_DOWN_TTL: Duration = Duration::from_secs(60);

/// `ExchangeRate::Provided#find_or_fetch_rate`'s `source` in the debug log and balance refresh.
const SOURCE: &str = "ExchangeRate.find_or_fetch_rate";

/// `ExchangeRate.find_or_fetch_rate`. `fail_fast` is Sure's `Current.session.present?`: a request
/// thread asking a fallback provider gets one short try, and skips it for a minute after it was
/// unreachable. Returns `None` when no rate can be found or fetched.
///
/// A rate the provider answers is stored (`cache`), and when no usable rate was stored for the date
/// before, a balance refresh is queued for it (`balance_refresh::enqueue`). A failed provider
/// answer falls back to the pair's USD legs, as `ExchangeRate::UsdCross` does, for the last
/// derived rate.
pub async fn find_or_fetch_rate(
    db: &Db,
    providers: &Providers,
    from: &str,
    to: &str,
    date: NaiveDate,
    cache: bool,
    fail_fast: bool,
) -> anyhow::Result<Option<Rate>> {
    if let Some(rate) = usable_rate_on(db, from, to, date).await? {
        return Ok(Some(rate));
    }

    // Reuse the nearest recently-cached rate before hitting the provider. Providers like Yahoo
    // Finance return the most recent trading-day rate (Friday for a Saturday request) and store it
    // under that date, so the exact lookup for the weekend date would always miss.
    if let Some(rate) = nearest_usable_rate(db, from, to, date).await? {
        return Ok(Some(rate));
    }

    // No provider configured (some self-hosted apps).
    let Some(configured) = providers.exchange_rates.clone() else {
        return Ok(None);
    };

    // Keyless fallback on a signed-in request: one short try, then skip the fallback for a minute
    // after it could not be reached, so loops cannot each wait. A lookup that got a response (an
    // HTTP error, an invalid rate) skips nothing else. Jobs keep their retries.
    let fail_fast = fail_fast && providers.exchange_rate_fallback();
    if fail_fast && cache::read(FALLBACK_DOWN_KEY).is_some() {
        return Ok(None);
    }
    let fx_provider = match (fail_fast, &providers.fail_fast_exchange_rates) {
        (true, Some(fast)) => fast.clone(),
        _ => configured,
    };

    let rate = match fx_provider.fetch_exchange_rate(from, to, date).await {
        Ok(rate) => {
            ExchangeRatePair::record_direct_quote(
                db,
                from,
                to,
                providers.exchange_rate_provider_name(),
            )
            .await?;
            rate
        }
        Err(error) => {
            if fail_fast && error.is_unreachable() {
                cache::write(FALLBACK_DOWN_KEY, json!(true), FALLBACK_DOWN_TTL);
            }
            // The provider has no such pair, but it may still quote both USD legs.
            let start_date = date - TimeDelta::days(NEAREST_RATE_LOOKBACK_DAYS);
            let crossed = UsdCross::new(fx_provider, db.clone())
                .rates(from, to, start_date, date, Some(&error))
                .await;
            match crossed.last() {
                Some(rate) => rate.clone(),
                // Provider error, and no USD legs either.
                None => return Ok(None),
            }
        }
    };

    if !cache {
        return Ok(Some(rate));
    }

    let provider_name = providers.exchange_rate_provider_name();
    let (stored_rate, stored_at) = match stored_row(db, &rate).await? {
        Some(row) => row,
        None => match insert_rate(db, &rate).await? {
            Some(created_at) => (rate.rate, created_at),
            None => {
                // Lost the insert race to another writer. Its row answers when it is usable;
                // otherwise the provider's rate stands, and no refresh is queued for the other
                // writer's row.
                let (stored, _) = stored_row(db, &rate).await?.ok_or_else(|| {
                    anyhow::anyhow!("exchange rate vanished after a conflicting insert")
                })?;
                return Ok(Some(if valid_rate(stored) {
                    Rate {
                        rate: stored,
                        ..rate
                    }
                } else {
                    rate
                }));
            }
        },
    };

    // Replace an unusable row with the provider's answer. Best-effort: if the write fails, the
    // provider's rate is still the answer, never the row it could not replace.
    if !valid_rate(stored_rate)
        && valid_rate(rate.rate)
        && let Err(error) = replace_rate(db, &rate).await
    {
        tracing::warn!(
            "Could not replace unusable exchange rate {}/{} on {}: {error}",
            rate.from,
            rate.to,
            rate.date
        );
    }

    // Reached only when no usable rate was stored for the date, so this rate is one a balance may
    // have had to do without (`ExchangeRate::BalanceRefresh`).
    let stored = StoredRate {
        from: rate.from.clone(),
        to: rate.to.clone(),
        date: rate.date,
        stored_at: Some(stored_at),
    };
    balance_refresh::enqueue(db, &[stored], SOURCE, Some(provider_name)).await;
    Ok(Some(rate))
}

/// `usable_rates.find_by(from, to, date)`.
async fn usable_rate_on(
    db: &Db,
    from: &str,
    to: &str,
    date: NaiveDate,
) -> sqlx::Result<Option<Rate>> {
    let row: Option<(NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT date, rate FROM exchange_rates
         WHERE from_currency = $1 AND to_currency = $2 AND date = $3 AND rate > 0",
    )
    .bind(from)
    .bind(to)
    .bind(date)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(date, rate)| rate_of(from, to, date, rate)))
}

/// `usable_rates.where(...).where(date: (date - LOOKBACK)..date).order(date: :desc).first`.
async fn nearest_usable_rate(
    db: &Db,
    from: &str,
    to: &str,
    date: NaiveDate,
) -> sqlx::Result<Option<Rate>> {
    let row: Option<(NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT date, rate FROM exchange_rates
         WHERE from_currency = $1 AND to_currency = $2 AND rate > 0
           AND date BETWEEN $3 AND $4
         ORDER BY date DESC LIMIT 1",
    )
    .bind(from)
    .bind(to)
    .bind(date - TimeDelta::days(NEAREST_RATE_LOOKBACK_DAYS))
    .bind(date)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(date, rate)| rate_of(from, to, date, rate)))
}

/// The stored row for the rate's pair and date, usable or not (`find_or_create_by!` finds any).
async fn stored_row(db: &Db, rate: &Rate) -> sqlx::Result<Option<(Decimal, NaiveDateTime)>> {
    sqlx::query_as(
        "SELECT rate, created_at FROM exchange_rates
         WHERE from_currency = $1 AND to_currency = $2 AND date = $3",
    )
    .bind(&rate.from)
    .bind(&rate.to)
    .bind(rate.date)
    .fetch_optional(db)
    .await
}

/// Inserts the rate unless a row for its pair and date exists. Returns the new row's `created_at`,
/// or `None` when another writer's row was already there.
async fn insert_rate(db: &Db, rate: &Rate) -> sqlx::Result<Option<NaiveDateTime>> {
    let now = Utc::now().naive_utc();
    sqlx::query_scalar(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $5)
         ON CONFLICT (from_currency, to_currency, date) DO NOTHING
         RETURNING created_at",
    )
    .bind(&rate.from)
    .bind(&rate.to)
    .bind(rate.date)
    .bind(rate.rate)
    .bind(now)
    .fetch_optional(db)
    .await
}

async fn replace_rate(db: &Db, rate: &Rate) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE exchange_rates SET rate = $4, updated_at = $5
         WHERE from_currency = $1 AND to_currency = $2 AND date = $3",
    )
    .bind(&rate.from)
    .bind(&rate.to)
    .bind(rate.date)
    .bind(rate.rate)
    .bind(Utc::now().naive_utc())
    .execute(db)
    .await?;
    Ok(())
}

fn rate_of(from: &str, to: &str, date: NaiveDate, rate: Decimal) -> Rate {
    Rate {
        date,
        from: from.to_string(),
        to: to.to_string(),
        rate,
    }
}
