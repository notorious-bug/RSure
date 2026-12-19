//! Ports of the price-provider tests in `test/models/security/provided_test.rb`:
//! `Security::Provided` (`price_data_provider`, `provider_status`, `find_or_fetch_price`,
//! `import_provider_prices`, `import_provider_details`) and the keyless substitute rules.
//!
//! Sure mocks providers with Mocha and reads `securities(:aapl)`. Here [`FakeProvider`] answers
//! with canned results, and [`providers`] builds the `Providers` registry each test needs. The
//! substitute tests use RSure's real `YahooFinance`, whose `venue_supported` makes no request.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::{Duration, NaiveDate, Utc};
use kernel::db::Db;
use kernel::models::Security;
use kernel::test_support::{self, TestDb};
use market_data::prices::provided::{
    ProviderStatus, find_or_fetch_price, import_provider_details, import_provider_prices,
    price_data_provider, provider_status,
};
use market_data::provider::{
    ErrorKind, Price, ProviderError, ProviderResult, Providers, SecurityInfo, SecurityMatch,
    SecurityProvider,
};
use market_data::providers::yahoo_finance::YahooFinance;
use serde_json::Value;
use uuid::Uuid;

/// A securities provider with canned answers. Its name is the settings key it stands in for.
struct FakeProvider {
    name: &'static str,
    info: ProviderResult<SecurityInfo>,
    price: ProviderResult<Price>,
    prices: ProviderResult<Vec<Price>>,
    info_calls: AtomicUsize,
    price_calls: AtomicUsize,
}

impl FakeProvider {
    fn named(name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            info: Err(ProviderError::new(
                name,
                ErrorKind::NotFound,
                "not configured",
            )),
            price: Err(ProviderError::new(
                name,
                ErrorKind::NotFound,
                "not configured",
            )),
            prices: Ok(Vec::new()),
            info_calls: AtomicUsize::new(0),
            price_calls: AtomicUsize::new(0),
        })
    }

    fn with_info(name: &'static str, info: ProviderResult<SecurityInfo>) -> Arc<Self> {
        Arc::new(Self {
            name,
            info,
            price: Err(ProviderError::new(
                name,
                ErrorKind::NotFound,
                "not configured",
            )),
            prices: Ok(Vec::new()),
            info_calls: AtomicUsize::new(0),
            price_calls: AtomicUsize::new(0),
        })
    }

    fn with_price(name: &'static str, price: ProviderResult<Price>) -> Arc<Self> {
        Arc::new(Self {
            name,
            info: Err(ProviderError::new(
                name,
                ErrorKind::NotFound,
                "not configured",
            )),
            price,
            prices: Ok(Vec::new()),
            info_calls: AtomicUsize::new(0),
            price_calls: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl SecurityProvider for FakeProvider {
    fn name(&self) -> &'static str {
        self.name
    }

    async fn search_securities(
        &self,
        _symbol: &str,
        _country_code: Option<&str>,
        _exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<Vec<SecurityMatch>> {
        Ok(Vec::new())
    }

    async fn fetch_security_info(
        &self,
        _symbol: &str,
        _exchange_operating_mic: Option<&str>,
    ) -> ProviderResult<SecurityInfo> {
        self.info_calls.fetch_add(1, Ordering::SeqCst);
        self.info.clone()
    }

    async fn fetch_security_price(
        &self,
        _symbol: &str,
        _exchange_operating_mic: Option<&str>,
        _date: NaiveDate,
    ) -> ProviderResult<Price> {
        self.price_calls.fetch_add(1, Ordering::SeqCst);
        self.price.clone()
    }

    async fn fetch_security_prices(
        &self,
        _symbol: &str,
        _exchange_operating_mic: Option<&str>,
        _start_date: NaiveDate,
        _end_date: NaiveDate,
    ) -> ProviderResult<Vec<Price>> {
        self.prices.clone()
    }
}

impl FakeProvider {
    /// A provider whose daily price series fails, as a rate-limited import sees it.
    fn failing_series(name: &'static str, error: ProviderError) -> Arc<Self> {
        Arc::new(Self {
            name,
            info: Err(ProviderError::new(
                name,
                ErrorKind::NotFound,
                "not configured",
            )),
            price: Err(ProviderError::new(
                name,
                ErrorKind::NotFound,
                "not configured",
            )),
            prices: Err(error),
            info_calls: AtomicUsize::new(0),
            price_calls: AtomicUsize::new(0),
        })
    }
}

/// `Security.providers` for a test: the built providers and the enabled settings keys.
fn providers(securities: Vec<Arc<dyn SecurityProvider>>, enabled: &[&str]) -> Providers {
    Providers {
        securities,
        enabled_security_providers: enabled.iter().map(|key| key.to_string()).collect(),
        ..Default::default()
    }
}

/// The keyless Yahoo, which RSure builds for every installation.
fn yahoo() -> Arc<dyn SecurityProvider> {
    Arc::new(YahooFinance::new())
}

// --- database helpers -------------------------------------------------------------------------

async fn new_db() -> TestDb {
    test_support::test_db().await
}

/// `securities(:aapl)`: the Sure fixture, loaded into a fresh database.
async fn aapl(db: &Db) -> Security {
    test_support::fixtures(db).await.expect("fixtures load");
    sqlx::query_as(
        "SELECT * FROM securities WHERE ticker = 'AAPL' AND exchange_operating_mic = 'XNAS'",
    )
    .fetch_one(db)
    .await
    .expect("aapl fixture loaded")
}

/// `Security.create!(ticker:, exchange_operating_mic:)`. Each test uses its own ticker: the
/// fallback and throttle caches are process-wide.
async fn security(
    db: &Db,
    ticker: &str,
    mic: Option<&str>,
    price_provider: Option<&str>,
) -> Security {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO securities (ticker, exchange_operating_mic, price_provider, created_at, updated_at) \
         VALUES ($1, $2, $3, now(), now()) RETURNING id",
    )
    .bind(ticker)
    .bind(mic)
    .bind(price_provider)
    .fetch_one(db)
    .await
    .expect("security inserted");
    reload(db, id).await
}

/// `@security.reload`.
async fn reload(db: &Db, id: Uuid) -> Security {
    sqlx::query_as("SELECT * FROM securities WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("security loaded")
}

/// `@security.update!(price_provider: ...)`.
async fn assign(db: &Db, security: &Security, price_provider: Option<&str>) -> Security {
    sqlx::query("UPDATE securities SET price_provider = $2 WHERE id = $1")
        .bind(security.id)
        .bind(price_provider)
        .execute(db)
        .await
        .expect("security updated");
    reload(db, security.id).await
}

async fn debug_log_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM debug_log_entries")
        .fetch_one(db)
        .await
        .expect("count")
}

/// The newest debug log entry: category, level, message, source, provider key and metadata.
async fn last_debug_entry(db: &Db) -> (String, String, String, String, Option<String>, Value) {
    let (category, level, message, source, provider_key, metadata): (
        String,
        String,
        String,
        String,
        Option<String>,
        String,
    ) = sqlx::query_as(
        "SELECT category, level, message, source, provider_key, metadata::text \
         FROM debug_log_entries ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(db)
    .await
    .expect("entry loaded");
    let metadata = serde_json::from_str(&metadata).expect("metadata is JSON");
    (category, level, message, source, provider_key, metadata)
}

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// `n.days.ago.to_date`.
fn ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

// --- price_data_provider ----------------------------------------------------------------------

/// Sure: test/models/security/provided_test.rb: "price_data_provider returns assigned provider"
#[tokio::test]
async fn price_data_provider_returns_assigned_provider() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let security = security(db, "PDP-ASSIGNED", Some("XNAS"), Some("tiingo")).await;
    let registry = providers(vec![FakeProvider::named("tiingo")], &["tiingo"]);

    let provider = price_data_provider(&registry, &security).expect("assigned provider");

    assert_eq!(provider.name(), "tiingo");
}

/// Sure: test/models/security/provided_test.rb: "price_data_provider returns nil when assigned provider is disabled"
#[tokio::test]
async fn price_data_provider_returns_nil_when_assigned_provider_is_disabled() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let security = security(db, "PDP-DISABLED", Some("XNAS"), Some("tiingo")).await;
    // The provider is built, but the settings do not enable it.
    let registry = providers(vec![FakeProvider::named("tiingo")], &[]);

    assert!(price_data_provider(&registry, &security).is_none());
}

/// Sure: test/models/security/provided_test.rb: "price_data_provider falls back to first provider when none assigned"
#[tokio::test]
async fn price_data_provider_falls_back_to_first_provider_when_none_assigned() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let security = security(db, "PDP-FALLBACK", Some("XNAS"), None).await;
    let registry = providers(vec![FakeProvider::named("fallback")], &["fallback"]);

    let provider = price_data_provider(&registry, &security).expect("first provider");

    assert_eq!(provider.name(), "fallback");
}

/// Sure: test/models/security/provided_test.rb: "import_provider_details logs provider metadata failures to debug log"
#[tokio::test]
async fn import_provider_details_logs_provider_metadata_failures_to_debug_log() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let security = aapl(db).await;
    let provider = FakeProvider::with_info(
        "twelve_data",
        Err(ProviderError::new(
            "twelve_data",
            ErrorKind::InvalidResponse,
            "metadata unavailable",
        )),
    );
    let registry = providers(vec![provider], &["twelve_data"]);

    let before = debug_log_count(db).await;
    import_provider_details(db, &registry, security.id, false)
        .await
        .expect("details import runs");

    assert_eq!(debug_log_count(db).await, before + 1);
    let (category, level, message, source, provider_key, metadata) = last_debug_entry(db).await;
    assert_eq!(category, "security_metadata_fetch");
    assert_eq!(level, "warn");
    assert_eq!(message, "Failed to get security info");
    assert_eq!(source, "Security");
    assert_eq!(metadata["security_id"], security.id.to_string());
    assert_eq!(metadata["ticker"], security.ticker);
    assert_eq!(metadata["provider_error"], "metadata unavailable");
    assert_eq!(provider_key.as_deref(), Some("twelve_data"));
}

/// RSure's own test of the gate Sure keeps: a security that already has a name and a logo is not
/// asked again unless `clear_cache` is set, and the answer's name and logo are stored.
#[tokio::test]
async fn import_provider_details_fetches_once_unless_clear_cache() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let security = security(db, "DETAILS-GATE", Some("XNAS"), None).await;
    let info = SecurityInfo {
        symbol: "DETAILS-GATE".to_string(),
        name: Some("Gate Corp".to_string()),
        logo_url: Some("https://logos.example/gate.png".to_string()),
        links: Some(Value::String("https://gate.example".to_string())),
        ..Default::default()
    };
    let provider = FakeProvider::with_info("gate_provider", Ok(info));
    let registry = providers(vec![provider.clone()], &["gate_provider"]);

    import_provider_details(db, &registry, security.id, false)
        .await
        .expect("first import");
    import_provider_details(db, &registry, security.id, false)
        .await
        .expect("second import");
    assert_eq!(provider.info_calls.load(Ordering::SeqCst), 1);

    let stored = reload(db, security.id).await;
    assert_eq!(stored.name.as_deref(), Some("Gate Corp"));
    assert_eq!(
        stored.logo_url.as_deref(),
        Some("https://logos.example/gate.png")
    );
    assert_eq!(stored.website_url.as_deref(), Some("https://gate.example"));

    import_provider_details(db, &registry, security.id, true)
        .await
        .expect("forced import");
    assert_eq!(provider.info_calls.load(Ordering::SeqCst), 2);
}

// --- find_or_fetch_price ----------------------------------------------------------------------

/// Sure: test/models/security/provided_test.rb: "find_or_fetch_price logs a debug entry when the provider fetch fails"
#[tokio::test]
async fn find_or_fetch_price_logs_a_debug_entry_when_the_provider_fetch_fails() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    // A fresh security, not the shared fixture: the throttle is keyed by security id and the
    // fixture's id is the same in every test.
    let security = security(db, "FOFP-LOGS", Some("XNAS"), None).await;
    let provider = FakeProvider::with_price(
        "twelve_data",
        Err(ProviderError::new(
            "twelve_data",
            ErrorKind::Http(404),
            "the server responded with status 404",
        )),
    );
    let registry = providers(vec![provider], &["twelve_data"]);

    let before = debug_log_count(db).await;
    let result = find_or_fetch_price(db, &registry, security.id, ago(5), true)
        .await
        .expect("lookup runs");

    assert!(result.is_none());
    assert_eq!(debug_log_count(db).await, before + 1);
    let (category, level, _message, _source, _provider_key, metadata) = last_debug_entry(db).await;
    assert_eq!(category, "security_price_fetch");
    assert_eq!(level, "warn");
    assert_eq!(metadata["security_id"], security.id.to_string());
    assert_eq!(
        metadata["provider_error"],
        "the server responded with status 404"
    );
}

/// Sure: test/models/security/provided_test.rb: "find_or_fetch_price only logs once per security per day (deduped)"
#[tokio::test]
async fn find_or_fetch_price_only_logs_once_per_security_per_day() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let security = security(db, "FOFP-DEDUPE", Some("XNAS"), None).await;
    let provider = FakeProvider::with_price(
        "twelve_data",
        Err(ProviderError::new(
            "twelve_data",
            ErrorKind::Unreachable,
            "boom",
        )),
    );
    let registry = providers(vec![provider.clone()], &["twelve_data"]);

    let before = debug_log_count(db).await;
    find_or_fetch_price(db, &registry, security.id, ago(5), true)
        .await
        .expect("first lookup");
    find_or_fetch_price(db, &registry, security.id, ago(6), true)
        .await
        .expect("second lookup");

    assert_eq!(provider.price_calls.load(Ordering::SeqCst), 2);
    assert_eq!(debug_log_count(db).await, before + 1);
}

// --- provider_status --------------------------------------------------------------------------

/// Sure: test/models/security/provided_test.rb: "provider_status returns provider_unavailable when assigned provider disabled"
#[tokio::test]
async fn provider_status_returns_provider_unavailable_when_assigned_provider_disabled() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let security = aapl(db).await;
    let security = assign(db, &security, Some("tiingo")).await;
    let registry = providers(vec![FakeProvider::named("tiingo")], &[]);

    assert_eq!(
        provider_status(&registry, &security),
        ProviderStatus::ProviderUnavailable
    );
    assert_eq!(
        provider_status(&registry, &security).as_str(),
        "provider_unavailable"
    );
}

/// Sure: test/models/security/provided_test.rb: "provider_status returns ok for healthy security"
#[tokio::test]
async fn provider_status_returns_ok_for_healthy_security() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let security = security(db, "PS-OK", Some("XNAS"), Some("twelve_data")).await;
    let registry = providers(vec![FakeProvider::named("twelve_data")], &["twelve_data"]);

    assert_eq!(provider_status(&registry, &security), ProviderStatus::Ok);
}

// --- keyless substitute -----------------------------------------------------------------------

/// Sure: test/models/security/provided_test.rb: "an unassigned share stays on the substitute beside Binance"
/// RSure has no Binance, so the share stays on the substitute alone.
#[tokio::test]
async fn an_unassigned_share_stays_on_the_substitute() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let share = security(db, "RDDT", Some("XNYS"), None).await;
    let registry = providers(vec![yahoo()], &["twelve_data"]);

    let provider = price_data_provider(&registry, &share).expect("substitute prices the share");

    assert_eq!(provider.name(), "yahoo_finance");
}

/// Sure: test/models/security/provided_test.rb: "an unassigned crypto security goes to Binance, not the substitute"
/// RSure has no crypto provider, so crypto gets no provider rather than Yahoo's.
#[tokio::test]
async fn an_unassigned_crypto_security_gets_no_provider() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let crypto = security(db, "CRYPTO:BTC-SUB", None, None).await;
    let binance_listed = security(db, "ETHUSD-SUB", Some("BNCX"), None).await;
    let registry = providers(vec![yahoo()], &["twelve_data"]);

    assert!(price_data_provider(&registry, &crypto).is_none());
    assert!(price_data_provider(&registry, &binance_listed).is_none());
}

/// Sure: test/models/security/provided_test.rb: "the substitute alone leaves an unassigned crypto security unpriced"
#[tokio::test]
async fn the_substitute_alone_leaves_an_unassigned_crypto_security_unpriced() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let crypto = security(db, "CRYPTO:BTC-ALONE", None, None).await;
    let registry = providers(vec![yahoo()], &["twelve_data"]);

    assert!(price_data_provider(&registry, &crypto).is_none());
}

/// Sure: test/models/security/provided_test.rb: "the substitute prices a ticker that already carries Yahoo's suffix"
#[tokio::test]
async fn the_substitute_prices_a_ticker_that_already_carries_yahoos_suffix() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let hsbc = security(db, "0005.HK", Some("XHKG"), None).await;
    let registry = providers(vec![yahoo()], &["twelve_data"]);

    let provider = price_data_provider(&registry, &hsbc).expect("substitute prices the listing");

    assert_eq!(provider.name(), "yahoo_finance");
}

/// Sure: test/models/security/provided_test.rb: "the substitute prices a US over-the-counter listing"
#[tokio::test]
async fn the_substitute_prices_a_us_over_the_counter_listing() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let otc = security(db, "NSRGY", Some("OTCM"), None).await;
    let registry = providers(vec![yahoo()], &["twelve_data"]);

    let provider = price_data_provider(&registry, &otc).expect("substitute prices the listing");

    assert_eq!(provider.name(), "yahoo_finance");
}

/// Sure: test/models/security/provided_test.rb: "the substitute prices an ASX listing it can map"
#[tokio::test]
async fn the_substitute_prices_an_asx_listing_it_can_map() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let bhp = security(db, "BHP", Some("XASX"), None).await;
    let registry = providers(vec![yahoo()], &["twelve_data"]);

    let provider = price_data_provider(&registry, &bhp).expect("substitute prices the listing");

    assert_eq!(provider.name(), "yahoo_finance");
}

/// Sure: test/models/security/provided_test.rb: "the substitute skips a non-US listing it cannot map"
#[tokio::test]
async fn the_substitute_skips_a_non_us_listing_it_cannot_map() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let hsbc = security(db, "0005", Some("XHKG"), None).await;
    let registry = providers(vec![yahoo()], &["twelve_data"]);

    assert!(price_data_provider(&registry, &hsbc).is_none());
}

/// Sure: test/models/security/provided_test.rb: "an explicitly enabled Yahoo still prices an unmapped listing"
#[tokio::test]
async fn an_explicitly_enabled_yahoo_still_prices_an_unmapped_listing() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let hsbc = security(db, "0005-EXPLICIT", Some("XHKG"), None).await;
    let registry = providers(vec![yahoo()], &["yahoo_finance"]);

    let provider = price_data_provider(&registry, &hsbc).expect("explicit Yahoo prices it");

    assert_eq!(provider.name(), "yahoo_finance");
}

/// Sure: test/models/security/provided_test.rb: "no fallback when the enabled list is explicitly empty"
#[tokio::test]
async fn no_fallback_when_the_enabled_list_is_explicitly_empty() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let security = aapl(db).await;
    let registry = providers(vec![yahoo()], &[]);

    assert!(price_data_provider(&registry, &security).is_none());
}

/// Sure: test/models/security/provided_test.rb: "an assigned twelve_data security stays unavailable under the fallback"
#[tokio::test]
async fn an_assigned_twelve_data_security_stays_unavailable_under_the_fallback() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let security = aapl(db).await;
    let security = assign(db, &security, Some("twelve_data")).await;
    let registry = providers(vec![yahoo()], &["twelve_data"]);

    assert!(price_data_provider(&registry, &security).is_none());
    assert_eq!(
        provider_status(&registry, &security),
        ProviderStatus::ProviderUnavailable
    );
}

// --- import_provider_prices -------------------------------------------------------------------

/// `Security#import_provider_prices` with no provider: nothing is imported and no error is
/// reported (Sure's `[0, nil]` branch).
#[tokio::test]
async fn import_provider_prices_without_a_provider_imports_nothing() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let security = security(db, "IPP-NONE", Some("XNYS"), None).await;
    let registry = providers(vec![], &[]);

    let (rows, error) = import_provider_prices(db, &registry, security.id, ago(3), ago(0), false)
        .await
        .expect("import runs");

    assert_eq!(rows, 0);
    assert!(error.is_none());
}

/// `Security#import_provider_prices` with a provider: the rows come from the importer and a
/// provider failure is returned as its message.
#[tokio::test]
async fn import_provider_prices_returns_the_provider_error() {
    let test_db = new_db().await;
    let db: &Db = &test_db;
    let security = security(db, "IPP-ERROR", Some("XNYS"), None).await;
    let provider = FakeProvider::failing_series(
        "twelve_data",
        ProviderError::new("twelve_data", ErrorKind::RateLimit, "rate limited"),
    );
    let registry = providers(vec![provider], &["twelve_data"]);

    let (rows, error) = import_provider_prices(db, &registry, security.id, ago(3), ago(0), false)
        .await
        .expect("import runs");

    assert_eq!(rows, 0);
    assert_eq!(error.as_deref(), Some("rate limited"));
}
