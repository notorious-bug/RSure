//! What every market data provider shares: Sure's `Provider`, `Provider::Response`,
//! `Provider::Error`, the `ExchangeRateConcept` and `SecurityConcept` interfaces, and the registry
//! that picks the configured provider (`Provider::Registry`, `ExchangeRate::Provided.provider`,
//! `Security::Provided.providers`).
//!
//! Sure's `Response(success?, data, error)` becomes `Result<T, ProviderError>`. A provider never
//! panics on a bad answer: it returns an error, and callers treat an error as "no data".
//!
//! Only keyless providers are ported: Frankfurter for exchange rates, Yahoo Finance for security
//! prices (and as an exchange-rate source when chosen). A setting naming any other provider falls
//! back to these, as Sure does when that provider has no API key.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::NaiveDate;
use kernel::db::Db;
use kernel::debug_log::{DebugLog, Level, capture};
use kernel::models::Settings;
use rust_decimal::Decimal;
use serde_json::json;

pub use kernel::fx::usd_cross::Rate;

/// Why a provider call failed. Sure keys on error classes (`RateLimitError`,
/// `AuthenticationError`) and on `failure_code: :unreachable`; this is the same information.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// HTTP 429, or the provider's own "too many requests" answer.
    RateLimit,
    /// The request got no HTTP response: timeout, refused or reset connection, TLS failure.
    Unreachable,
    /// The provider refused the credentials (Yahoo's cookie and crumb).
    Authentication,
    /// Any other HTTP error status.
    Http(u16),
    /// The answer could not be read, or had an unexpected shape.
    InvalidResponse,
    /// The provider answered, but has nothing for the request (unknown symbol, no data in range).
    NotFound,
    /// The request was refused before it was sent (bad dates, blank symbol).
    InvalidRequest,
}

/// `Provider::Error` and its per-provider subclasses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    /// The provider key, such as `"frankfurter"` or `"yahoo_finance"`.
    pub provider: &'static str,
    pub kind: ErrorKind,
    pub message: String,
    /// Opaque response metadata, usually the upstream body.
    pub details: Option<String>,
}

impl ProviderError {
    pub fn new(provider: &'static str, kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            provider,
            kind,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: impl Into<String>) -> Self {
        self.details = Some(details.into());
        self
    }

    /// `failure_code == :unreachable`.
    pub fn is_unreachable(&self) -> bool {
        self.kind == ErrorKind::Unreachable
    }

    /// `ExchangeRate::UsdCross::PROVIDER_FAILURES`: errors that say the provider failed, not that
    /// it lacks the pair.
    pub fn is_provider_failure(&self) -> bool {
        matches!(self.kind, ErrorKind::RateLimit | ErrorKind::Authentication)
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProviderError {}

pub type ProviderResult<T> = Result<T, ProviderError>;

/// `Provider::SecurityConcept::Security`: one search result.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SecurityMatch {
    pub symbol: String,
    pub name: Option<String>,
    pub logo_url: Option<String>,
    pub exchange_operating_mic: Option<String>,
    pub country_code: Option<String>,
    pub currency: Option<String>,
    pub isin: Option<String>,
}

/// `Provider::SecurityConcept::SecurityInfo`, without the classification and fund fields
/// (sector, industry, constituents, fund weights), which RSure does not port.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SecurityInfo {
    pub symbol: String,
    pub name: Option<String>,
    /// Free-form JSON as the provider gives it (`securities.links`).
    pub links: Option<serde_json::Value>,
    pub logo_url: Option<String>,
    pub description: Option<String>,
    pub kind: Option<String>,
    pub exchange_operating_mic: Option<String>,
}

/// `Provider::SecurityConcept::Price`: a closing price on a date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Price {
    pub symbol: String,
    pub date: NaiveDate,
    pub price: Decimal,
    pub currency: String,
    pub exchange_operating_mic: Option<String>,
}

/// `Provider::ExchangeRateConcept`.
#[async_trait]
pub trait ExchangeRateProvider: Send + Sync {
    /// The provider key stored in `exchange_rate_pairs.provider_name` (`"frankfurter"`).
    fn name(&self) -> &'static str;

    async fn fetch_exchange_rate(
        &self,
        from: &str,
        to: &str,
        date: NaiveDate,
    ) -> ProviderResult<Rate>;

    async fn fetch_exchange_rates(
        &self,
        from: &str,
        to: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Rate>>;

    /// Whether a pair the provider lacks may be derived from its two USD legs.
    fn usd_cross(&self) -> bool {
        true
    }

    /// Calendar days of history the provider can return; `None` when unbounded.
    fn max_history_days(&self) -> Option<i64> {
        None
    }
}

/// `Provider::SecurityConcept`, without classification and fund constituents.
#[async_trait]
pub trait SecurityProvider: Send + Sync {
    /// The provider key stored in `securities.price_provider` (`"yahoo_finance"`).
    fn name(&self) -> &'static str;

    async fn search_securities(
        &self,
        symbol: &str,
        country_code: Option<&str>,
        exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<Vec<SecurityMatch>>;

    async fn fetch_security_info(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<SecurityInfo>;

    async fn fetch_security_price(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
        date: NaiveDate,
    ) -> ProviderResult<Price>;

    async fn fetch_security_prices(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Price>>;

    /// Calendar days of history the provider can return; `None` when unbounded.
    fn max_history_days(&self) -> Option<i64> {
        None
    }

    /// `Provider::YahooFinance.venue_supported?`: whether the provider can price a listing on this
    /// venue. Used when the provider stands in for one without a key.
    fn venue_supported(&self, _exchange_operating_mic: Option<&str>, _ticker: &str) -> bool {
        true
    }
}

/// `Provider::ExchangeRateConcept::RateValidation`: wraps a provider so only rates that can
/// convert an amount (finite and positive, `kernel::fx::valid_rate`) reach callers. A single
/// unusable rate becomes an error; unusable rows of a range are dropped, so the importer treats
/// their dates as gaps. Either way the drop is written to the debug log.
pub struct ValidatedRates {
    inner: Arc<dyn ExchangeRateProvider>,
    db: Option<Db>,
}

impl ValidatedRates {
    /// `db` receives the debug log entries; `None` skips them (tests of a bare provider).
    pub fn new(inner: Arc<dyn ExchangeRateProvider>, db: Option<Db>) -> Self {
        Self { inner, db }
    }

    async fn report_invalid(&self, from: &str, to: &str, rates: &[Rate]) {
        let message = format!(
            "{} returned {} invalid exchange rate(s) for {from}/{to}",
            provider_class_name(self.inner.name()),
            rates.len()
        );
        tracing::warn!("{message}");
        let Some(db) = &self.db else { return };
        let rates: Vec<_> = rates
            .iter()
            .map(|rate| json!({ "date": rate.date.to_string(), "rate": rate.rate.to_string() }))
            .collect();
        capture(
            db,
            DebugLog::new(
                "exchange_rates",
                Level::Warn,
                message,
                provider_class_name(self.inner.name()),
            )
            .with_provider_key(self.inner.name())
            .with_metadata(json!({ "from": from, "to": to, "rates": rates })),
        )
        .await;
    }
}

#[async_trait]
impl ExchangeRateProvider for ValidatedRates {
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    async fn fetch_exchange_rate(
        &self,
        from: &str,
        to: &str,
        date: NaiveDate,
    ) -> ProviderResult<Rate> {
        let rate = self.inner.fetch_exchange_rate(from, to, date).await?;
        if kernel::fx::valid_rate(rate.rate) {
            return Ok(rate);
        }
        self.report_invalid(from, to, std::slice::from_ref(&rate))
            .await;
        Err(ProviderError::new(
            self.inner.name(),
            ErrorKind::InvalidResponse,
            format!(
                "{} returned an invalid exchange rate for {from}/{to} on {date}: {}",
                provider_class_name(self.inner.name()),
                rate.rate
            ),
        ))
    }

    async fn fetch_exchange_rates(
        &self,
        from: &str,
        to: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Rate>> {
        let rates = self
            .inner
            .fetch_exchange_rates(from, to, start_date, end_date)
            .await?;
        let (valid, invalid): (Vec<Rate>, Vec<Rate>) = rates
            .into_iter()
            .partition(|rate| kernel::fx::valid_rate(rate.rate));
        if !invalid.is_empty() {
            self.report_invalid(from, to, &invalid).await;
        }
        Ok(valid)
    }

    fn usd_cross(&self) -> bool {
        self.inner.usd_cross()
    }

    fn max_history_days(&self) -> Option<i64> {
        self.inner.max_history_days()
    }
}

/// Sure's class name for a provider key, used as the `source` of debug log entries
/// (`Provider::Frankfurter`).
pub fn provider_class_name(key: &str) -> &'static str {
    match key {
        "frankfurter" => "Provider::Frankfurter",
        "yahoo_finance" => "Provider::YahooFinance",
        _ => "Provider",
    }
}

/// The exchange-rate provider keys RSure can build.
pub const EXCHANGE_RATE_PROVIDERS: [&str; 2] = ["frankfurter", "yahoo_finance"];
/// The securities provider keys RSure can build.
pub const SECURITY_PROVIDERS: [&str; 1] = ["yahoo_finance"];
/// `Security::Provided::KEYLESS_FALLBACK_PROVIDER`.
pub const KEYLESS_SECURITY_PROVIDER: &str = "yahoo_finance";
/// `Setting::DEFAULT_EXCHANGE_RATE_PROVIDER`. Twelve Data needs a key RSure never has, so it
/// always resolves to the keyless fallback.
pub const DEFAULT_EXCHANGE_RATE_PROVIDER: &str = "twelve_data";
/// The keyless exchange-rate provider used when the configured one is unavailable.
pub const KEYLESS_EXCHANGE_RATE_PROVIDER: &str = "frankfurter";

/// The providers market data code runs against. Production builds it from the settings with
/// [`Providers::from_settings`]; tests build it with fakes or providers pointed at a mock server.
#[derive(Clone, Default)]
pub struct Providers {
    /// `ExchangeRate.provider`, already wrapped in [`ValidatedRates`]. `None` only in tests.
    pub exchange_rates: Option<Arc<dyn ExchangeRateProvider>>,
    /// The keyless fallback for a request thread: one short try, no retries
    /// (`Provider::Frankfurter.new(timeout: 3, max_retries: 0)`), wrapped in [`ValidatedRates`].
    pub fail_fast_exchange_rates: Option<Arc<dyn ExchangeRateProvider>>,
    /// `ExchangeRate.configured_provider_name`: what the settings ask for, which may be a provider
    /// RSure lacks.
    pub configured_exchange_rate_provider: String,
    /// `Security.providers`, in order. Empty when none is configured (tests only).
    pub securities: Vec<Arc<dyn SecurityProvider>>,
    /// `Setting.enabled_securities_providers`: the keys the settings enable, including ones RSure
    /// lacks.
    pub enabled_security_providers: Vec<String>,
}

impl Providers {
    /// `ExchangeRate.provider_name`: the key of the provider in use.
    pub fn exchange_rate_provider_name(&self) -> &str {
        self.exchange_rates
            .as_ref()
            .map_or(KEYLESS_EXCHANGE_RATE_PROVIDER, |p| p.name())
    }

    /// `ExchangeRate.fallback_provider?`.
    pub fn exchange_rate_fallback(&self) -> bool {
        self.exchange_rate_provider_name() != self.configured_exchange_rate_provider
    }

    /// `Security.provider`: the first enabled securities provider.
    pub fn security_provider(&self) -> Option<&Arc<dyn SecurityProvider>> {
        self.securities.first()
    }

    /// `Security.provider_for(name)`: the provider with this key, when the settings enable it.
    pub fn security_provider_for(&self, name: &str) -> Option<&Arc<dyn SecurityProvider>> {
        if !self.enabled_security_providers.iter().any(|p| p == name) {
            return None;
        }
        self.securities.iter().find(|p| p.name() == name)
    }

    /// `Security.keyless_substitute?(provider)`: the provider is Yahoo standing in for enabled
    /// providers RSure cannot build, rather than a Yahoo the user enabled.
    pub fn keyless_substitute(&self, provider: &dyn SecurityProvider) -> bool {
        provider.name() == KEYLESS_SECURITY_PROVIDER
            && !self
                .enabled_security_providers
                .iter()
                .any(|p| p == KEYLESS_SECURITY_PROVIDER)
    }

    /// The providers the instance settings ask for: Sure's registry lookups, limited to the
    /// keyless providers RSure has. A test of a web handler replaces them with
    /// [`override_providers`], so no test reaches a real provider.
    pub async fn from_settings(db: &Db) -> anyhow::Result<Self> {
        if let Some(providers) = overridden() {
            return Ok(providers);
        }
        let configured = configured_exchange_rate_provider(db).await?;
        let rates: Arc<dyn ExchangeRateProvider> = match configured.as_str() {
            "yahoo_finance" => {
                Arc::new(crate::providers::yahoo_finance::YahooFinance::new().with_db(db.clone()))
            }
            _ => Arc::new(crate::providers::frankfurter::Frankfurter::new()),
        };
        // Sure builds every enabled provider it has a key for and puts Yahoo in first place when
        // the first one can't be built. RSure builds only Yahoo, so Yahoo is always the list.
        let enabled = enabled_securities_providers(db).await?;
        let fail_fast: Arc<dyn ExchangeRateProvider> =
            Arc::new(crate::providers::frankfurter::Frankfurter::fail_fast());
        Ok(Self {
            exchange_rates: Some(Arc::new(ValidatedRates::new(rates, Some(db.clone())))),
            fail_fast_exchange_rates: Some(Arc::new(ValidatedRates::new(
                fail_fast,
                Some(db.clone()),
            ))),
            configured_exchange_rate_provider: configured,
            securities: vec![Arc::new(
                crate::providers::yahoo_finance::YahooFinance::new().with_db(db.clone()),
            )],
            enabled_security_providers: enabled,
        })
    }
}

/// `ExchangeRate.configured_provider_name`: the `EXCHANGE_RATE_PROVIDER` environment variable
/// (trimmed and lowercased) when not blank, else the saved setting when not blank, else the
/// default.
pub async fn configured_exchange_rate_provider(db: &Db) -> anyhow::Result<String> {
    if let Some(value) = env_present("EXCHANGE_RATE_PROVIDER") {
        return Ok(value.to_lowercase());
    }
    Ok(setting_present(db, "exchange_rate_provider")
        .await?
        .unwrap_or_else(|| DEFAULT_EXCHANGE_RATE_PROVIDER.to_string()))
}

/// `Setting.enabled_securities_providers`: the comma-separated `SECURITIES_PROVIDERS` variable or
/// `securities_providers` setting, else the single `SECURITIES_PROVIDER` variable or
/// `securities_provider` setting (whose default is Twelve Data).
pub async fn enabled_securities_providers(db: &Db) -> anyhow::Result<Vec<String>> {
    let plural = match env_present("SECURITIES_PROVIDERS") {
        Some(value) => Some(value),
        None => setting_present(db, "securities_providers").await?,
    };
    if let Some(plural) = plural {
        return Ok(plural
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .collect());
    }
    let single = match env_present("SECURITIES_PROVIDER") {
        Some(value) => Some(value),
        None => match Settings::get(db, "securities_provider").await? {
            // A saved value, even a blank one, replaces the default.
            Some(value) => value.as_str().map(str::to_string).filter(|v| !v.is_empty()),
            None => Some(DEFAULT_SECURITIES_PROVIDER.to_string()),
        },
    };
    Ok(single.into_iter().collect())
}

/// `Setting::DEFAULT_SECURITIES_PROVIDER`.
pub const DEFAULT_SECURITIES_PROVIDER: &str = "twelve_data";

fn env_present(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

async fn setting_present(db: &Db, key: &str) -> anyhow::Result<Option<String>> {
    Ok(Settings::get(db, key)
        .await?
        .as_ref()
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string))
}

fn override_slot() -> &'static std::sync::RwLock<Option<Providers>> {
    static SLOT: std::sync::OnceLock<std::sync::RwLock<Option<Providers>>> =
        std::sync::OnceLock::new();
    SLOT.get_or_init(|| std::sync::RwLock::new(None))
}

fn overridden() -> Option<Providers> {
    override_slot()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Makes every later [`Providers::from_settings`] in this process return `providers`. For tests of
/// handlers that build their own providers: set it once per test binary, with fakes that answer
/// every test of that binary, since tests run in parallel.
#[doc(hidden)]
pub fn override_providers(providers: Providers) {
    *override_slot()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(providers);
}

/// Like [`override_providers`], but leaves an override that is already set in place. Test support
/// modules use it, so a test binary that installs its own fakes first is not overwritten by the
/// default.
#[doc(hidden)]
pub fn override_providers_if_unset(providers: Providers) {
    let mut slot = override_slot()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if slot.is_none() {
        *slot = Some(providers);
    }
}
