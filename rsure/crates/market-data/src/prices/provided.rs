//! `Security::Provided`, without classification, fund constituents and brand logos.
//!
//! The provider a security is priced by comes from [`price_data_provider`]. Sure's keyless
//! substitute rules apply: when Yahoo stands in for providers that cannot be built, crypto gets no
//! provider (RSure has no crypto provider) and a listing Yahoo cannot resolve gets none either.

use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use chrono::{NaiveDate, Utc};
use kernel::db::Db;
use kernel::debug_log::{DebugLog, Level, capture};
use kernel::models::Security;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::cache;
use crate::prices::importer::PriceImporter;
use crate::provider::{ProviderError, Providers, SecurityProvider, provider_class_name};

/// `Provider::BinancePublic::BINANCE_MIC`: the MIC of a crypto listing. Its provider is not ported,
/// so a crypto security never gets one.
const BINANCE_MIC: &str = "BNCX";
/// `Provider::BinancePublic::CRYPTO_PREFIX`: the ticker the holdings processors write for a crypto
/// asset that has no MIC.
const CRYPTO_PREFIX: &str = "CRYPTO:";

/// How long a failed price fetch is logged once per security per day (`expires_in: 24.hours`).
const FAILED_FETCH_LOG_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// `Security::Provided#provider_status`'s symbols.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderStatus {
    /// The security has an assigned provider that is no longer enabled or buildable.
    ProviderUnavailable,
    /// The security is offline.
    Offline,
    /// No provider prices the security.
    NoProvider,
    /// The last fetch failed, so the prices may be stale.
    Stale,
    /// The security has a provider and its last fetch succeeded.
    Ok,
}

impl ProviderStatus {
    /// The symbol Sure's `provider_status` returns, as a string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProviderUnavailable => "provider_unavailable",
            Self::Offline => "offline",
            Self::NoProvider => "no_provider",
            Self::Stale => "stale",
            Self::Ok => "ok",
        }
    }
}

/// A price found or fetched by [`find_or_fetch_price`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundPrice {
    pub date: NaiveDate,
    pub price: Decimal,
    pub currency: String,
}

/// `Security#price_data_provider`: the provider that prices this security, or `None` when it has
/// none. An assigned provider is used only while the settings enable it; it is never replaced by
/// another one.
pub fn price_data_provider(
    providers: &Providers,
    security: &Security,
) -> Option<Arc<dyn SecurityProvider>> {
    if let Some(assigned) = security
        .price_provider
        .as_deref()
        .filter(|name| !name.trim().is_empty())
    {
        return providers.security_provider_for(assigned).cloned();
    }

    let default = default_provider(providers)?;
    if !providers.keyless_substitute(default.as_ref()) {
        return Some(default.clone());
    }

    // Yahoo stands in for a provider with no key. It serves the shares, ETFs and funds that
    // provider would have priced; crypto has no provider here, and a listing Yahoo cannot resolve
    // is skipped rather than priced as another one.
    if is_crypto_listing(security) {
        return None;
    }
    if default.venue_supported(security.exchange_operating_mic.as_deref(), &security.ticker) {
        return Some(default.clone());
    }
    None
}

/// `Security.providers.first`. The settings must enable at least one provider: an empty list
/// means no provider at all, as Sure's `Security.providers` is then empty.
fn default_provider(providers: &Providers) -> Option<&Arc<dyn SecurityProvider>> {
    if providers.enabled_security_providers.is_empty() {
        return None;
    }
    providers.security_provider()
}

/// `Security#crypto_listing?`: a Binance listing, or the `CRYPTO:` ticker the holdings processors
/// write without a MIC.
fn is_crypto_listing(security: &Security) -> bool {
    security.exchange_operating_mic.as_deref() == Some(BINANCE_MIC)
        || security.ticker.starts_with(CRYPTO_PREFIX)
}

/// `Security#provider_status`. Delegates to [`price_data_provider`], as Sure does.
pub fn provider_status(providers: &Providers, security: &Security) -> ProviderStatus {
    let resolved = price_data_provider(providers, security);

    if resolved.is_none() && security.price_provider.is_some() {
        return ProviderStatus::ProviderUnavailable;
    }
    if security.offline {
        return ProviderStatus::Offline;
    }
    if resolved.is_none() {
        return ProviderStatus::NoProvider;
    }
    if security.failed_fetch_count > 0 {
        return ProviderStatus::Stale;
    }
    ProviderStatus::Ok
}

/// `Security#import_provider_prices`: `(rows upserted, provider error message)`. `(0, None)`
/// when the security has no provider.
pub async fn import_provider_prices(
    db: &Db,
    providers: &Providers,
    security_id: Uuid,
    start_date: NaiveDate,
    end_date: NaiveDate,
    clear_cache: bool,
) -> anyhow::Result<(usize, Option<String>)> {
    let security = load_security(db, security_id).await?;
    let Some(provider) = price_data_provider(providers, &security) else {
        tracing::warn!("No provider configured for Security.import_provider_prices");
        return Ok((0, None));
    };

    let mut importer = PriceImporter::new(security, provider, start_date, end_date, clear_cache);
    let rows = importer.import_provider_prices(db).await?;
    Ok((rows, importer.provider_error))
}

/// `Security#import_provider_details`: name, logo and website from the provider, fetched once
/// unless `clear_cache`. Failures are logged, not returned.
///
/// Classification, fund constituents and brand logos are not ported, so the gate is only "has a
/// name and a logo or website".
pub async fn import_provider_details(
    db: &Db,
    providers: &Providers,
    security_id: Uuid,
    clear_cache: bool,
) -> anyhow::Result<()> {
    let security = load_security(db, security_id).await?;
    let Some(provider) = price_data_provider(providers, &security) else {
        tracing::warn!("No provider configured for Security.import_provider_details");
        return Ok(());
    };

    let has_metadata =
        present(&security.name) && (present(&security.logo_url) || present(&security.website_url));
    if has_metadata && !clear_cache {
        return Ok(());
    }

    let provider_key = provider.name();
    match provider
        .fetch_security_info(&security.ticker, security.exchange_operating_mic.as_deref())
        .await
    {
        Ok(info) => {
            // Only fields the provider returned are written, so a provider without metadata
            // leaves the existing values alone.
            let name = info.name.filter(|value| !value.trim().is_empty());
            let logo_url = info.logo_url.filter(|value| !value.trim().is_empty());
            let website_url = info
                .links
                .as_ref()
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_string);
            if name.is_none() && logo_url.is_none() && website_url.is_none() {
                return Ok(());
            }
            sqlx::query(
                "UPDATE securities SET \
                   name = COALESCE($2, name), \
                   logo_url = COALESCE($3, logo_url), \
                   website_url = COALESCE($4, website_url), \
                   updated_at = now() \
                 WHERE id = $1",
            )
            .bind(security.id)
            .bind(name)
            .bind(logo_url)
            .bind(website_url)
            .execute(db)
            .await?;
        }
        Err(error) => {
            tracing::warn!(
                "Failed to fetch security info for {} from {}: {}",
                security.ticker,
                provider_class_name(provider_key),
                error.message
            );
            capture(
                db,
                DebugLog::new(
                    "security_metadata_fetch",
                    Level::Warn,
                    "Failed to get security info",
                    "Security",
                )
                .with_provider_key(provider_key)
                .with_metadata(json!({
                    "security_id": security.id,
                    "ticker": security.ticker,
                    "provider_error": error.message,
                })),
            )
            .await;
        }
    }
    Ok(())
}

/// `Security#find_or_fetch_price`: the stored price on `date`, else one fetched from the provider.
/// A fetched price is stored when `cache` is set. Failures are logged (once per security per day)
/// and return `None`, so a page load never fails on a price.
pub async fn find_or_fetch_price(
    db: &Db,
    providers: &Providers,
    security_id: Uuid,
    date: NaiveDate,
    cache: bool,
) -> anyhow::Result<Option<FoundPrice>> {
    if let Some(stored) = stored_price(db, security_id, date).await? {
        return Ok(Some(stored));
    }

    let security = load_security(db, security_id).await?;
    // Offline securities (for example custom tickers from SimpleFIN) are never fetched.
    if security.offline {
        return Ok(None);
    }
    let Some(provider) = price_data_provider(providers, &security) else {
        return Ok(None);
    };

    let price = match provider
        .fetch_security_price(
            &security.ticker,
            security.exchange_operating_mic.as_deref(),
            date,
        )
        .await
    {
        Ok(price) => price,
        Err(error) => {
            log_failed_price_fetch(db, &security, &error, provider.name()).await;
            return Ok(None);
        }
    };

    if cache {
        store_price(db, security_id, price.date, price.price, &price.currency).await?;
    }
    Ok(Some(FoundPrice {
        date: price.date,
        price: price.price,
        currency: price.currency,
    }))
}

/// `Security#log_failed_price_fetch`. Throttled to one entry per security per day, so a page with
/// many holdings missing today's price does not flood the debug log.
async fn log_failed_price_fetch(
    db: &Db,
    security: &Security,
    error: &ProviderError,
    provider_key: &str,
) {
    let today = Utc::now().date_naive();
    let cache_key = format!("security_price_fetch_log:{}:{today}", security.id);
    if !cache::write_unless_exist(&cache_key, json!(true), FAILED_FETCH_LOG_TTL) {
        return;
    }

    capture(
        db,
        DebugLog::new(
            "security_price_fetch",
            Level::Warn,
            "find_or_fetch_price failed",
            "Security",
        )
        .with_provider_key(provider_key)
        .with_metadata(json!({
            "security_id": security.id,
            "ticker": security.ticker,
            "provider_error": error.message,
        })),
    )
    .await;
}

/// `Security#prices.find_by(date:)`.
async fn stored_price(
    db: &Db,
    security_id: Uuid,
    date: NaiveDate,
) -> anyhow::Result<Option<FoundPrice>> {
    let row: Option<(NaiveDate, Decimal, String)> = sqlx::query_as(
        "SELECT date, price, currency FROM security_prices \
         WHERE security_id = $1 AND date = $2 LIMIT 1",
    )
    .bind(security_id)
    .bind(date)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(date, price, currency)| FoundPrice {
        date,
        price,
        currency,
    }))
}

/// `Security::Price.find_or_create_by!(security_id:, date:, currency:) { price = ... }`: an
/// existing row for the day and currency is kept as it is.
async fn store_price(
    db: &Db,
    security_id: Uuid,
    date: NaiveDate,
    price: Decimal,
    currency: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO security_prices \
           (security_id, date, price, currency, provisional, carried_forward, created_at, updated_at) \
         SELECT $1::uuid, $2::date, $3::numeric, $4::varchar, false, false, now(), now() \
         WHERE NOT EXISTS ( \
           SELECT 1 FROM security_prices \
           WHERE security_id = $1::uuid AND date = $2::date AND currency = $4::varchar)",
    )
    .bind(security_id)
    .bind(date)
    .bind(price)
    .bind(currency)
    .execute(db)
    .await?;
    Ok(())
}

async fn load_security(db: &Db, security_id: Uuid) -> anyhow::Result<Security> {
    sqlx::query_as("SELECT * FROM securities WHERE id = $1")
        .bind(security_id)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| anyhow!("security {security_id} not found"))
}

/// Sure's `present?` for an optional string column: not NULL and not blank.
fn present(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|text| !text.trim().is_empty())
}
