//! `Provider::YahooFinance`: keyless exchange rates and security prices from Yahoo's chart API.
//!
//! - [`client`]: the HTTP clients, retries, the process-wide pacing and the cookie and crumb
//! - [`chart`]: rates, prices, the currency pair fallback and the date checks
//! - [`symbols`]: ticker, currency and exchange tables
//!
//! Security search and security info are not ported yet; they return "not ported yet" errors.

pub mod chart;
pub mod client;
pub mod symbols;

use std::time::Duration;

use async_trait::async_trait;
use chrono::NaiveDate;
use kernel::db::Db;
use kernel::debug_log::{DebugLog, capture};
use kernel::fx::usd_cross::Rate;

use self::client::Client;
use crate::provider::{
    ErrorKind, ExchangeRateProvider, Price, ProviderError, ProviderResult, SecurityInfo,
    SecurityMatch, SecurityProvider,
};

/// The provider key stored in `exchange_rate_pairs.provider_name` and `securities.price_provider`.
pub const PROVIDER: &str = "yahoo_finance";
/// The `source` of this provider's debug log entries (`Provider::YahooFinance`).
pub const SOURCE: &str = "Provider::YahooFinance";
/// The default base URL (`Provider::YahooFinance#base_url`).
pub const DEFAULT_BASE_URL: &str = "https://query1.finance.yahoo.com";
/// The cookie endpoint (`fc.yahoo.com`), which answers 404 yet sets the cookie.
const COOKIE_URL: &str = "https://fc.yahoo.com";
/// The cache prefix of Sure's provider (`@cache_prefix = "yahoo_finance"`).
const CACHE_PREFIX: &str = "yahoo_finance";

/// `Provider::YahooFinance`. Cheap to clone; clones share the HTTP connection pool.
#[derive(Clone)]
pub struct YahooFinance {
    base_url: String,
    cookie_url: String,
    cache_prefix: String,
    client: Client,
    /// Receives the debug log entries. `None` skips them (tests of a bare provider).
    db: Option<Db>,
}

impl YahooFinance {
    /// The provider for production: the base URL from `YAHOO_FINANCE_URL` when set, else Yahoo's
    /// query host, and the retry and pacing settings from the environment.
    pub fn new() -> Self {
        let base_url =
            std::env::var("YAHOO_FINANCE_URL").unwrap_or_else(|_| DEFAULT_BASE_URL.to_string());
        Self {
            base_url,
            cookie_url: COOKIE_URL.to_string(),
            cache_prefix: CACHE_PREFIX.to_string(),
            client: Client::from_env(),
            db: None,
        }
    }

    /// The provider against a base URL, for tests. The cookie endpoint moves to `{base}/cookie`
    /// and pacing and retries are off, so a test runs without waiting. Set them back with the
    /// builders below.
    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        let base_url = base_url.into();
        Self {
            cookie_url: format!("{base_url}/cookie"),
            base_url,
            cache_prefix: CACHE_PREFIX.to_string(),
            client: Client::new(0, Duration::ZERO, Duration::ZERO, client::MAX_REQUEST_WAIT),
            db: None,
        }
    }

    /// Writes the debug log entries of failed requests to this database.
    pub fn with_db(mut self, db: Db) -> Self {
        self.db = Some(db);
        self
    }

    /// Retries after the first attempt, and the wait before the first retry.
    pub fn with_retries(mut self, max_retries: u32, retry_interval: Duration) -> Self {
        self.client.max_retries = max_retries;
        self.client.retry_interval = retry_interval;
        self
    }

    /// The least time between two attempts of any instance. Zero turns pacing off.
    pub fn with_min_request_interval(mut self, min_interval: Duration) -> Self {
        self.client.min_interval = min_interval;
        self
    }

    /// The longest an attempt queues for its pacing slot.
    pub fn with_max_request_wait(mut self, max_wait: Duration) -> Self {
        self.client.max_wait = max_wait;
        self
    }

    /// Keys the result and crumb caches under another prefix, so a test's entries cannot collide
    /// with another test's in the process-wide cache.
    pub fn with_cache_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.cache_prefix = prefix.into();
        self
    }

    /// `Provider::YahooFinance#max_retries`.
    pub fn max_retries(&self) -> u32 {
        self.client.max_retries
    }

    /// `Provider::YahooFinance#retry_interval`.
    pub fn retry_interval(&self) -> Duration {
        self.client.retry_interval
    }

    /// `Provider::YahooFinance#min_request_interval`.
    pub fn min_request_interval(&self) -> Duration {
        self.client.min_interval
    }

    /// The HTTP client of this provider.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// `Provider::YahooFinance#base_url`.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// `DebugLogEntry.capture`, when a database is set.
    pub(crate) async fn capture(&self, entry: DebugLog) {
        if let Some(db) = &self.db {
            capture(db, entry).await;
        }
    }
}

impl Default for YahooFinance {
    fn default() -> Self {
        Self::new()
    }
}

fn not_ported<T>() -> ProviderResult<T> {
    Err(ProviderError::new(
        PROVIDER,
        ErrorKind::InvalidRequest,
        "not ported yet",
    ))
}

#[async_trait]
impl ExchangeRateProvider for YahooFinance {
    fn name(&self) -> &'static str {
        PROVIDER
    }

    async fn fetch_exchange_rate(
        &self,
        from: &str,
        to: &str,
        date: NaiveDate,
    ) -> ProviderResult<Rate> {
        self.exchange_rate(from, to, date).await
    }

    async fn fetch_exchange_rates(
        &self,
        from: &str,
        to: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Rate>> {
        self.exchange_rates(from, to, start_date, end_date).await
    }

    fn max_history_days(&self) -> Option<i64> {
        Some(chart::MAX_HISTORY_DAYS)
    }
}

#[async_trait]
impl SecurityProvider for YahooFinance {
    fn name(&self) -> &'static str {
        PROVIDER
    }

    async fn search_securities(
        &self,
        _symbol: &str,
        _country_code: Option<&str>,
        _exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<Vec<SecurityMatch>> {
        not_ported()
    }

    async fn fetch_security_info(
        &self,
        _symbol: &str,
        _exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<SecurityInfo> {
        not_ported()
    }

    async fn fetch_security_price(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
        date: NaiveDate,
    ) -> ProviderResult<Price> {
        self.security_price(symbol, exchange_operating_mic, date)
            .await
    }

    async fn fetch_security_prices(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Price>> {
        self.security_prices(symbol, exchange_operating_mic, start_date, end_date)
            .await
    }

    fn max_history_days(&self) -> Option<i64> {
        Some(chart::MAX_HISTORY_DAYS)
    }

    fn venue_supported(&self, exchange_operating_mic: Option<&str>, ticker: &str) -> bool {
        symbols::venue_supported(exchange_operating_mic, ticker)
    }
}
