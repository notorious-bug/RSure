//! Ports of `test/models/security/health_checker_test.rb`: `Security::HealthChecker` and its
//! `check_all` batching.
//!
//! Sure stubs `price_data_provider` for every security with a Mocha mock. Here every security is
//! priced by [`FakeProvider`], which answers each `fetch_security_prices` call from a list (the
//! last answer repeats) and records the calls, so each `.expects(...)` becomes an assertion on the
//! recorded calls.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{Duration, NaiveDate, NaiveDateTime, Utc};
use kernel::db::Db;
use kernel::models::Security;
use kernel::test_support::{self, TestDb};
use market_data::prices::health_checker::{
    DAILY_BATCH_SIZE, HEALTH_CHECK_INTERVAL_DAYS, LOOKBACK_DAYS, MAX_CONSECUTIVE_FAILURES,
    check_all, run_check,
};
use market_data::provider::{
    ErrorKind, Price, ProviderError, ProviderResult, Providers, SecurityInfo, SecurityMatch,
    SecurityProvider,
};
use rust_decimal::Decimal;
use serde_json::Value;
use uuid::Uuid;

/// The arguments of one `fetch_security_prices` call.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Call {
    symbol: String,
    exchange_operating_mic: Option<String>,
    start_date: NaiveDate,
    end_date: NaiveDate,
}

/// A securities provider that answers price-series requests from a list. The last answer repeats.
struct FakeProvider {
    answers: Vec<ProviderResult<Vec<Price>>>,
    calls: Mutex<Vec<Call>>,
}

impl FakeProvider {
    fn answering(answers: Vec<ProviderResult<Vec<Price>>>) -> Arc<Self> {
        Arc::new(Self {
            answers,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("calls lock").clone()
    }
}

#[async_trait]
impl SecurityProvider for FakeProvider {
    fn name(&self) -> &'static str {
        "mock"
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
        Err(ProviderError::new("mock", ErrorKind::NotFound, "not used"))
    }

    async fn fetch_security_price(
        &self,
        _symbol: &str,
        _exchange_operating_mic: Option<&str>,
        _date: NaiveDate,
    ) -> ProviderResult<Price> {
        Err(ProviderError::new("mock", ErrorKind::NotFound, "not used"))
    }

    async fn fetch_security_prices(
        &self,
        symbol: &str,
        exchange_operating_mic: Option<&str>,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Price>> {
        let index = {
            let mut calls = self.calls.lock().expect("calls lock");
            calls.push(Call {
                symbol: symbol.to_string(),
                exchange_operating_mic: exchange_operating_mic.map(str::to_string),
                start_date,
                end_date,
            });
            calls.len() - 1
        };
        let answer = self.answers.get(index).or(self.answers.last());
        answer.cloned().expect("a fake answer is configured")
    }
}

/// A provider that always answers `answer`.
fn always(answer: ProviderResult<Vec<Price>>) -> Arc<FakeProvider> {
    FakeProvider::answering(vec![answer])
}

fn failure() -> ProviderResult<Vec<Price>> {
    Err(ProviderError::new(
        "mock",
        ErrorKind::NotFound,
        "No prices found",
    ))
}

fn quote(date: NaiveDate, price: Decimal) -> Price {
    Price {
        symbol: "NEW".to_string(),
        date,
        price,
        currency: "USD".to_string(),
        exchange_operating_mic: None,
    }
}

/// The providers the health checks run against: the fake is the only one, and the settings enable
/// it, so every security with no assigned provider is priced by it.
fn providers(provider: Arc<FakeProvider>) -> Providers {
    Providers {
        securities: vec![provider],
        enabled_security_providers: vec!["mock".to_string()],
        ..Default::default()
    }
}

/// `Date.current - Security::HealthChecker::LOOKBACK_DAYS` and `Date.current`.
fn lookback_window() -> (NaiveDate, NaiveDate) {
    let today = Utc::now().date_naive();
    (today - Duration::days(LOOKBACK_DAYS), today)
}

/// The argument set every health check asks for, for `ticker` on no exchange.
fn expected_call(ticker: &str) -> Call {
    let (start_date, end_date) = lookback_window();
    Call {
        symbol: ticker.to_string(),
        exchange_operating_mic: None,
        start_date,
        end_date,
    }
}

// --- database helpers -------------------------------------------------------------------------

async fn new_db() -> TestDb {
    test_support::test_db().await
}

fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

/// `Security.create!(ticker:, offline:, last_health_check_at:)`.
async fn insert(
    db: &Db,
    ticker: &str,
    offline: bool,
    last_health_check_at: Option<NaiveDateTime>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO securities (ticker, offline, last_health_check_at, created_at, updated_at) \
         VALUES ($1, $2, $3, now(), now()) RETURNING id",
    )
    .bind(ticker)
    .bind(offline)
    .bind(last_health_check_at)
    .fetch_one(db)
    .await
    .expect("security inserted")
}

/// `@security.reload`.
async fn reload(db: &Db, id: Uuid) -> Security {
    sqlx::query_as("SELECT * FROM securities WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("security loaded")
}

/// `Security::Price.create!(security:, date:, price:, currency: "USD")`.
async fn store_price(db: &Db, id: Uuid, date: NaiveDate, price: i64) {
    sqlx::query(
        "INSERT INTO security_prices (security_id, date, price, currency, created_at, updated_at) \
         VALUES ($1, $2, $3, 'USD', now(), now())",
    )
    .bind(id)
    .bind(date)
    .bind(Decimal::from(price))
    .execute(db)
    .await
    .expect("price inserted");
}

async fn price_count(db: &Db, id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM security_prices WHERE security_id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("count")
}

async fn debug_log_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM debug_log_entries")
        .fetch_one(db)
        .await
        .expect("count")
}

/// The newest debug log entry: category, level, metadata.
async fn last_debug_entry(db: &Db) -> (String, String, Value) {
    let (category, level, metadata): (String, String, String) = sqlx::query_as(
        "SELECT category, level, metadata::text FROM debug_log_entries ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(db)
    .await
    .expect("entry loaded");
    (
        category,
        level,
        serde_json::from_str(&metadata).expect("metadata is JSON"),
    )
}

/// The setup every Sure test shares: the securities of `setup do`, by ticker.
struct Seeded {
    new_offline_security: Uuid,
    due_for_check_security: Uuid,
    offline_never_checked_with_prices: Uuid,
}

async fn seed(db: &Db) -> Seeded {
    let hours = |n: i64| now() - Duration::hours(n);
    let days = |n: i64| now() - Duration::days(n);
    // `Security::HealthChecker::HEALTH_CHECK_INTERVAL.ago - 1.day`
    let due = now() - Duration::days(HEALTH_CHECK_INTERVAL_DAYS) - Duration::days(1);
    // Brand new, no health check has been run yet.
    insert(db, "NEW", false, None).await;
    // Online, recently checked, healthy.
    insert(db, "HEALTHY", false, Some(hours(2))).await;
    // Offline, last checked 20 days ago, so it is due again.
    insert(db, "OFFLINE", true, Some(days(20))).await;
    Seeded {
        // New, offline: checked, and it stays offline unless it gets a price.
        new_offline_security: insert(db, "NEW_OFFLINE", true, None).await,
        // Online, due for a health check.
        due_for_check_security: insert(db, "DUE", false, Some(due)).await,
        // Offline, never checked, with prices: converts to online on success.
        offline_never_checked_with_prices: insert(db, "OFFLINE_NEVER_CHECKED", true, None).await,
    }
}

/// `Security::HealthChecker.new(security).run_check`, with the security reloaded first.
async fn check(db: &Db, providers: &Providers, id: Uuid) {
    let security = reload(db, id).await;
    run_check(db, providers, &security)
        .await
        .expect("health check runs");
}

// --- tests ------------------------------------------------------------------------------------

/// Sure: test/models/security/health_checker_test.rb: "any security without a health check runs"
#[tokio::test]
async fn any_security_without_a_health_check_runs() {
    let db = new_db().await;
    let db: &Db = &db;
    seed(db).await;
    let provider = always(Ok(vec![quote(Utc::now().date_naive(), Decimal::from(100))]));
    let registry = providers(provider.clone());

    // Never-checked securities, plus those whose last check is at least the interval old.
    let expected: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM securities WHERE last_health_check_at IS NULL OR last_health_check_at <= $1",
    )
    .bind(now() - Duration::days(HEALTH_CHECK_INTERVAL_DAYS))
    .fetch_one(db)
    .await
    .expect("count");

    check_all(db, &registry).await.expect("check_all runs");

    assert_eq!(provider.calls().len() as i64, expected);
    assert_eq!(expected, 5);
}

/// Sure: test/models/security/health_checker_test.rb: "offline security with no health check that fails stays offline"
#[tokio::test]
async fn offline_security_with_no_health_check_that_fails_stays_offline() {
    let db = new_db().await;
    let db: &Db = &db;
    let seeded = seed(db).await;
    let provider = always(failure());
    let registry = providers(provider.clone());

    check(db, &registry, seeded.new_offline_security).await;

    assert_eq!(provider.calls(), vec![expected_call("NEW_OFFLINE")]);
    let security = reload(db, seeded.new_offline_security).await;
    assert_eq!(security.failed_fetch_count, 1);
    assert!(security.offline);
}

/// Sure: test/models/security/health_checker_test.rb: "after enough consecutive health check failures, security with existing price history goes offline but keeps its prices"
#[tokio::test]
async fn after_enough_failures_a_security_with_price_history_goes_offline_and_keeps_prices() {
    let db = new_db().await;
    let db: &Db = &db;
    let seeded = seed(db).await;
    store_price(
        db,
        seeded.due_for_check_security,
        Utc::now().date_naive(),
        100,
    )
    .await;
    let provider = always(failure());
    let registry = providers(provider.clone());

    for _ in 0..MAX_CONSECUTIVE_FAILURES {
        check(db, &registry, seeded.due_for_check_security).await;
    }
    let security = reload(db, seeded.due_for_check_security).await;
    assert!(!security.offline);
    assert_eq!(price_count(db, seeded.due_for_check_security).await, 1);

    // The failure that exceeds the maximum: five failed new fetches do not make the existing
    // history untrustworthy, so it is kept.
    let before = debug_log_count(db).await;
    check(db, &registry, seeded.due_for_check_security).await;
    assert_eq!(debug_log_count(db).await, before + 1);

    let security = reload(db, seeded.due_for_check_security).await;
    assert!(security.offline);
    assert_eq!(
        security.offline_reason.as_deref(),
        Some("health_check_failed")
    );
    assert_eq!(
        price_count(db, seeded.due_for_check_security).await,
        1,
        "Existing price history must be preserved"
    );

    let (category, level, metadata) = last_debug_entry(db).await;
    assert_eq!(category, "security_health_check");
    assert_eq!(level, "error");
    assert_eq!(metadata["had_price_history"], true);
    assert_eq!(provider.calls().len() as i32, MAX_CONSECUTIVE_FAILURES + 1);
}

/// Sure: test/models/security/health_checker_test.rb: "after enough consecutive health check failures, security with no prior price history goes offline with no prices to preserve"
#[tokio::test]
async fn after_enough_failures_a_security_with_no_price_history_goes_offline_with_no_prices() {
    let db = new_db().await;
    let db: &Db = &db;
    let seeded = seed(db).await;
    let provider = always(failure());
    let registry = providers(provider.clone());

    for _ in 0..MAX_CONSECUTIVE_FAILURES {
        check(db, &registry, seeded.due_for_check_security).await;
    }

    let before = debug_log_count(db).await;
    check(db, &registry, seeded.due_for_check_security).await;
    assert_eq!(debug_log_count(db).await, before + 1);

    let security = reload(db, seeded.due_for_check_security).await;
    assert!(security.offline);
    assert_eq!(price_count(db, seeded.due_for_check_security).await, 0);

    let (category, level, metadata) = last_debug_entry(db).await;
    assert_eq!(category, "security_health_check");
    assert_eq!(level, "error");
    assert_eq!(metadata["had_price_history"], false);
}

/// Sure: test/models/security/health_checker_test.rb: "an intermediate (non-terminal) health check failure logs a warn-level debug entry"
#[tokio::test]
async fn an_intermediate_failure_logs_a_warn_level_debug_entry() {
    let db = new_db().await;
    let db: &Db = &db;
    let seeded = seed(db).await;
    let provider = always(failure());
    let registry = providers(provider.clone());

    let before = debug_log_count(db).await;
    check(db, &registry, seeded.due_for_check_security).await;
    assert_eq!(debug_log_count(db).await, before + 1);

    assert!(!reload(db, seeded.due_for_check_security).await.offline);
    let (category, level, metadata) = last_debug_entry(db).await;
    assert_eq!(category, "security_health_check");
    assert_eq!(level, "warn");
    assert_eq!(metadata["failed_fetch_count"], 1);
}

/// Sure: test/models/security/health_checker_test.rb: "run_check does not count a missing/unavailable provider as a fetch failure"
#[tokio::test]
async fn a_missing_provider_is_not_counted_as_a_fetch_failure() {
    let db = new_db().await;
    let db: &Db = &db;
    let seeded = seed(db).await;
    // The assigned provider is not enabled, so the security has no provider.
    sqlx::query(
        "UPDATE securities SET offline = true, offline_reason = 'provider_disabled', \
         price_provider = 'twelve_data' WHERE id = $1",
    )
    .bind(seeded.due_for_check_security)
    .execute(db)
    .await
    .expect("security updated");
    let provider = always(failure());
    let registry = providers(provider.clone());

    let before = debug_log_count(db).await;
    check(db, &registry, seeded.due_for_check_security).await;

    assert!(provider.calls().is_empty());
    assert_eq!(debug_log_count(db).await, before);
    let security = reload(db, seeded.due_for_check_security).await;
    assert!(security.offline);
    assert_eq!(
        security.offline_reason.as_deref(),
        Some("provider_disabled")
    );
    assert_eq!(security.failed_fetch_count, 0);
    assert!(
        security.last_health_check_at.is_some(),
        "Skipped checks still update last_health_check_at so they aren't re-queued daily"
    );
}

/// Sure: test/models/security/health_checker_test.rb: "failure incrementor increases for each health check failure"
#[tokio::test]
async fn failure_incrementor_increases_for_each_health_check_failure() {
    let db = new_db().await;
    let db: &Db = &db;
    let seeded = seed(db).await;
    let provider = always(failure());
    let registry = providers(provider.clone());

    check(db, &registry, seeded.due_for_check_security).await;
    assert_eq!(
        reload(db, seeded.due_for_check_security)
            .await
            .failed_fetch_count,
        1
    );

    check(db, &registry, seeded.due_for_check_security).await;
    assert_eq!(
        reload(db, seeded.due_for_check_security)
            .await
            .failed_fetch_count,
        2
    );
    assert_eq!(provider.calls().len(), 2);
}

/// Sure: test/models/security/health_checker_test.rb: "failure incrementor resets to 0 when health check succeeds"
#[tokio::test]
async fn failure_incrementor_resets_to_0_when_health_check_succeeds() {
    let db = new_db().await;
    let db: &Db = &db;
    let seeded = seed(db).await;
    let provider = always(Ok(vec![quote(Utc::now().date_naive(), Decimal::from(100))]));
    let registry = providers(provider.clone());

    let id = seeded.offline_never_checked_with_prices;
    assert!(reload(db, id).await.offline);

    check(db, &registry, id).await;

    assert_eq!(
        provider.calls(),
        vec![expected_call("OFFLINE_NEVER_CHECKED")]
    );
    let security = reload(db, id).await;
    assert!(!security.offline);
    assert_eq!(security.failed_fetch_count, 0);
    assert!(security.failed_fetch_at.is_none());
}

/// Sure: test/models/security/health_checker_test.rb: "health check succeeds on an earlier close in the window when today's close is missing"
#[tokio::test]
async fn health_check_succeeds_on_an_earlier_close_in_the_window() {
    let db = new_db().await;
    let db: &Db = &db;
    let seeded = seed(db).await;
    let earlier = Utc::now().date_naive() - Duration::days(3);
    let provider = always(Ok(vec![quote(earlier, Decimal::new(10025, 2))]));
    let registry = providers(provider.clone());

    check(db, &registry, seeded.new_offline_security).await;

    assert_eq!(provider.calls(), vec![expected_call("NEW_OFFLINE")]);
    let security = reload(db, seeded.new_offline_security).await;
    assert!(!security.offline);
    assert_eq!(security.failed_fetch_count, 0);
}

/// Sure: test/models/security/health_checker_test.rb: "a successful response without a usable price counts as a failure"
///
/// Sure's second answer also holds a nil price. RSure's `Price` carries a `Decimal`, so that case
/// cannot be built; the zero price stands for "no usable price".
#[tokio::test]
async fn a_successful_response_without_a_usable_price_counts_as_a_failure() {
    let db = new_db().await;
    let db: &Db = &db;
    let seeded = seed(db).await;
    let today = Utc::now().date_naive();
    let provider = FakeProvider::answering(vec![
        Ok(Vec::new()),
        Ok(vec![quote(today - Duration::days(1), Decimal::ZERO)]),
    ]);
    let registry = providers(provider.clone());

    check(db, &registry, seeded.due_for_check_security).await;
    assert_eq!(
        reload(db, seeded.due_for_check_security)
            .await
            .failed_fetch_count,
        1
    );

    check(db, &registry, seeded.due_for_check_security).await;
    assert_eq!(
        reload(db, seeded.due_for_check_security)
            .await
            .failed_fetch_count,
        2
    );
}

/// Not a Sure test: `check_all` walks the due securities with `DAILY_BATCH_SIZE` as the cap on
/// already-checked ones. The batch is oldest-check-first, so the cap is what the scheduler sees.
#[tokio::test]
async fn check_all_caps_already_checked_securities_at_the_daily_batch_size() {
    let db = new_db().await;
    let db: &Db = &db;
    let due = now() - Duration::days(HEALTH_CHECK_INTERVAL_DAYS) - Duration::days(1);
    for index in 0..(DAILY_BATCH_SIZE + 5) {
        insert(db, &format!("BATCH-{index}"), false, Some(due)).await;
    }
    let provider = always(Ok(vec![quote(Utc::now().date_naive(), Decimal::from(100))]));
    let registry = providers(provider.clone());

    check_all(db, &registry).await.expect("check_all runs");

    assert_eq!(provider.calls().len() as i64, DAILY_BATCH_SIZE);
}
