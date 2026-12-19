//! `ExchangeRate.find_or_fetch_rate`, ported from `test/models/exchange_rate_test.rb`. Providers are
//! fakes that answer canned rates and record their calls.
//!
//! Each test uses its own currency pair where it reaches the USD-leg derivation, because the miss
//! cache (`ExchangeRate::UsdCross`) is process-wide. The keyless fallback's "down for a minute"
//! marker (`FALLBACK_DOWN_KEY`) is also process-wide, so those tests run one at a time.
//!
//! Not ported, with reasons:
//! - "uses the configured provider when it has an API key": RSure has no Twelve Data provider.
//! - "a padded or capitalised ENV provider resolves to its registry name": it sets the
//!   `EXCHANGE_RATE_PROVIDER` process variable, which parallel tests would see.
//! - "builds the provider once per lookup, so its throttle spaces the direct request and the legs":
//!   Sure builds the provider object per lookup; RSure receives a `Providers` built once.
//! - "a refresh that cannot be queued when a transaction commits does not fail the commit": RSure
//!   queues the refresh on the pool after the rate is stored, so there is no commit to defer to.
//! - "find_or_fetch_rate returns the provider's rate when a racing writer saved an unusable one" and
//!   "... when replacing an unusable row fails": the table's CHECK constraint
//!   (`chk_exchange_rates_rate_positive`) rejects the zero row these tests build in memory, so no
//!   unusable row can be stored to race with or to replace.
//! - "rates_for leaves out a provider rate it could not store": `rates_for` is `kernel::fx` (no
//!   fetching), and it depends on the same unusable-row case as above.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{NaiveDate, TimeDelta, Utc};
use kernel::db::Db;
use kernel::models::{ExchangeRatePair, Settings};
use kernel::test_support::{fixtures, test_db};
use market_data::cache;
use market_data::exchange_rates::balance_refresh::{JOB, StoredRate};
use market_data::exchange_rates::lookup::{FALLBACK_DOWN_KEY, find_or_fetch_rate};
use market_data::provider::{
    ErrorKind, ExchangeRateProvider, ProviderError, ProviderResult, Providers, Rate,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::json;

/// Serialises the tests that use the keyless fallback, since its marker is process-wide.
static KEYLESS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The canned answers of one pair, oldest first.
type Answers<T> = Mutex<HashMap<(String, String), VecDeque<ProviderResult<T>>>>;

/// A provider with canned answers per pair. Each answer queue is consumed oldest first, and its last
/// answer repeats. Unanswered calls fail with `NotFound`.
struct FakeRates {
    name: &'static str,
    singles: Answers<Rate>,
    ranges: Answers<Vec<Rate>>,
    single_calls: Mutex<Vec<(String, String, NaiveDate)>>,
    range_calls: Mutex<Vec<(String, String, NaiveDate, NaiveDate)>>,
}

impl FakeRates {
    fn new(name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            singles: Mutex::new(HashMap::new()),
            ranges: Mutex::new(HashMap::new()),
            single_calls: Mutex::new(Vec::new()),
            range_calls: Mutex::new(Vec::new()),
        })
    }

    /// The answer of `fetch_exchange_rate` for the pair.
    fn single(&self, from: &str, to: &str, answer: ProviderResult<Rate>) {
        self.singles
            .lock()
            .unwrap()
            .entry((from.to_string(), to.to_string()))
            .or_default()
            .push_back(answer);
    }

    /// The answer of `fetch_exchange_rates` for the pair.
    fn range(&self, from: &str, to: &str, answer: ProviderResult<Vec<Rate>>) {
        self.ranges
            .lock()
            .unwrap()
            .entry((from.to_string(), to.to_string()))
            .or_default()
            .push_back(answer);
    }

    fn single_calls_for(&self, from: &str, to: &str) -> usize {
        self.single_calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(f, t, _)| f == from && t == to)
            .count()
    }

    fn range_calls(&self) -> Vec<(String, String, NaiveDate, NaiveDate)> {
        self.range_calls.lock().unwrap().clone()
    }
}

fn take<T: Clone>(queue: &mut VecDeque<T>) -> Option<T> {
    if queue.len() > 1 {
        queue.pop_front()
    } else {
        queue.front().cloned()
    }
}

#[async_trait]
impl ExchangeRateProvider for FakeRates {
    fn name(&self) -> &'static str {
        self.name
    }

    async fn fetch_exchange_rate(
        &self,
        from: &str,
        to: &str,
        date: NaiveDate,
    ) -> ProviderResult<Rate> {
        self.single_calls
            .lock()
            .unwrap()
            .push((from.to_string(), to.to_string(), date));
        let mut singles = self.singles.lock().unwrap();
        singles
            .get_mut(&(from.to_string(), to.to_string()))
            .and_then(take)
            .unwrap_or_else(|| {
                Err(ProviderError::new(
                    self.name,
                    ErrorKind::NotFound,
                    "no answer",
                ))
            })
    }

    async fn fetch_exchange_rates(
        &self,
        from: &str,
        to: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Rate>> {
        self.range_calls.lock().unwrap().push((
            from.to_string(),
            to.to_string(),
            start_date,
            end_date,
        ));
        let mut ranges = self.ranges.lock().unwrap();
        ranges
            .get_mut(&(from.to_string(), to.to_string()))
            .and_then(take)
            .unwrap_or_else(|| {
                Err(ProviderError::new(
                    self.name,
                    ErrorKind::NotFound,
                    "no answer",
                ))
            })
    }
}

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

fn days_ago(n: i64) -> NaiveDate {
    today() - TimeDelta::days(n)
}

fn rate(date: NaiveDate, from: &str, to: &str, value: Decimal) -> Rate {
    Rate {
        date,
        from: from.to_string(),
        to: to.to_string(),
        rate: value,
    }
}

fn ok_single(date: NaiveDate, from: &str, to: &str, value: Decimal) -> ProviderResult<Rate> {
    Ok(rate(date, from, to, value))
}

fn fail(kind: ErrorKind, message: &str) -> ProviderError {
    ProviderError::new("frankfurter", kind, message)
}

/// `Providers` with a configured provider (`exchange_rates`) and an optional fail-fast one.
fn providers(
    main: &Arc<FakeRates>,
    fail_fast: Option<&Arc<FakeRates>>,
    configured: &str,
) -> Providers {
    let main: Arc<dyn ExchangeRateProvider> = main.clone();
    let fail_fast: Option<Arc<dyn ExchangeRateProvider>> =
        fail_fast.map(|fake| fake.clone() as Arc<dyn ExchangeRateProvider>);
    Providers {
        exchange_rates: Some(main),
        fail_fast_exchange_rates: fail_fast,
        configured_exchange_rate_provider: configured.to_string(),
        ..Default::default()
    }
}

/// A keyless fallback: the configured provider (Twelve Data, without a key) is replaced by
/// Frankfurter, which is what `fail_fast` asks for.
fn keyless(main: &Arc<FakeRates>, fail_fast: &Arc<FakeRates>) -> Providers {
    providers(main, Some(fail_fast), "twelve_data")
}

/// Clears the keyless marker, as a fresh minute would, and holds the lock for the test.
async fn keyless_guard() -> tokio::sync::MutexGuard<'static, ()> {
    let guard = KEYLESS.lock().await;
    cache::delete(FALLBACK_DOWN_KEY);
    guard
}

async fn count_rates(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM exchange_rates")
        .fetch_one(db)
        .await
        .unwrap()
}

async fn count_exchange_rate_logs(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM debug_log_entries WHERE category = 'exchange_rates'")
        .fetch_one(db)
        .await
        .unwrap()
}

async fn count_jobs(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM rsure_jobs WHERE name = $1")
        .bind(JOB)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Sure: test/models/exchange_rate_test.rb: "falls back to Frankfurter when the configured provider has no API key"
///
/// Asserts the provider's name rather than its class, since RSure's providers are named.
#[tokio::test]
async fn falls_back_to_frankfurter_when_the_configured_provider_has_no_api_key() {
    let db = test_db().await;
    Settings::set(&db, "exchange_rate_provider", json!("twelve_data"))
        .await
        .unwrap();

    let providers = Providers::from_settings(&db).await.unwrap();

    assert_eq!(providers.exchange_rate_provider_name(), "frankfurter");
    assert_eq!(providers.configured_exchange_rate_provider, "twelve_data");
    assert!(providers.exchange_rate_fallback());
}

/// Sure: test/models/exchange_rate_test.rb: "a blank saved provider resolves to the default instead of raising"
#[tokio::test]
async fn a_blank_saved_provider_resolves_to_the_default_instead_of_raising() {
    let db = test_db().await;
    Settings::set(&db, "exchange_rate_provider", json!(""))
        .await
        .unwrap();
    assert_eq!(
        Settings::get(&db, "exchange_rate_provider").await.unwrap(),
        Some(json!("")),
        "precondition: a blank row is stored"
    );

    let providers = Providers::from_settings(&db).await.unwrap();

    assert_eq!(providers.configured_exchange_rate_provider, "twelve_data");
    assert_eq!(providers.exchange_rate_provider_name(), "frankfurter");
}

/// Sure: test/models/exchange_rate_test.rb: "keyless fallback on a signed-in request tries Frankfurter once, then skips it for a minute"
///
/// Partial port: the `Money` conversions and `rates_for` calls of the Sure test are not ported
/// (`kernel::fx`). "travel 61.seconds" is replaced by deleting the marker, which is what its expiry
/// does.
#[tokio::test]
async fn keyless_fallback_on_a_signed_in_request_tries_frankfurter_once_then_skips_it_for_a_minute()
{
    let _guard = keyless_guard().await;
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    let fast = FakeRates::new("frankfurter");
    fast.single("SEK", "JPY", Err(fail(ErrorKind::Unreachable, "timeout")));
    let providers = keyless(&main, &fast);
    let date = today();

    for _ in 0..10 {
        assert!(
            find_or_fetch_rate(&db, &providers, "SEK", "JPY", date, true, true)
                .await
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(fast.single_calls_for("SEK", "JPY"), 1);

    cache::delete(FALLBACK_DOWN_KEY);
    assert!(
        find_or_fetch_rate(&db, &providers, "SEK", "JPY", date, true, true)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(fast.single_calls_for("SEK", "JPY"), 2);
}

/// Sure: test/models/exchange_rate_test.rb: "keyless fallback keeps checking other pairs after an unsupported one"
#[tokio::test]
async fn keyless_fallback_keeps_checking_other_pairs_after_an_unsupported_one() {
    let _guard = keyless_guard().await;
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    let fast = FakeRates::new("frankfurter");
    fast.single("XAG", "JPY", Err(fail(ErrorKind::Http(404), "not found")));
    fast.single("SEK", "JPY", ok_single(today(), "SEK", "JPY", dec!(14.2)));
    let providers = keyless(&main, &fast);
    let date = today();

    assert!(
        find_or_fetch_rate(&db, &providers, "XAG", "JPY", date, true, true)
            .await
            .unwrap()
            .is_none()
    );
    let found = find_or_fetch_rate(&db, &providers, "SEK", "JPY", date, true, true)
        .await
        .unwrap()
        .expect("SEK/JPY is found");
    assert_eq!(found.rate, dec!(14.2));
}

/// Sure: test/models/exchange_rate_test.rb: "keyless fallback keeps checking other pairs after an invalid rate for one"
///
/// The fakes answer the invalid rates as the provider's `InvalidResponse` error, which is what
/// `ValidatedRates` turns them into.
#[tokio::test]
async fn keyless_fallback_keeps_checking_other_pairs_after_an_invalid_rate_for_one() {
    let _guard = keyless_guard().await;
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    let fast = FakeRates::new("frankfurter");
    fast.single(
        "SEK",
        "JPY",
        Err(fail(ErrorKind::InvalidResponse, "rate 0")),
    );
    fast.single(
        "DKK",
        "JPY",
        Err(fail(ErrorKind::InvalidResponse, "rate null")),
    );
    fast.single("NOK", "JPY", ok_single(today(), "NOK", "JPY", dec!(13.9)));
    let providers = keyless(&main, &fast);
    let date = today();

    assert!(
        find_or_fetch_rate(&db, &providers, "SEK", "JPY", date, true, true)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        find_or_fetch_rate(&db, &providers, "DKK", "JPY", date, true, true)
            .await
            .unwrap()
            .is_none()
    );
    let found = find_or_fetch_rate(&db, &providers, "NOK", "JPY", date, true, true)
        .await
        .unwrap()
        .expect("NOK/JPY is found");
    assert_eq!(found.rate, dec!(13.9));
}

/// Sure: test/models/exchange_rate_test.rb: "keyless fallback skips Frankfurter for a minute after a refused connection"
#[tokio::test]
async fn keyless_fallback_skips_frankfurter_for_a_minute_after_a_refused_connection() {
    let _guard = keyless_guard().await;
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    let fast = FakeRates::new("frankfurter");
    fast.single(
        "SEK",
        "JPY",
        Err(fail(ErrorKind::Unreachable, "connection refused")),
    );
    fast.single("NOK", "JPY", ok_single(today(), "NOK", "JPY", dec!(13.9)));
    let providers = keyless(&main, &fast);
    let date = today();

    assert!(
        find_or_fetch_rate(&db, &providers, "SEK", "JPY", date, true, true)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        find_or_fetch_rate(&db, &providers, "NOK", "JPY", date, true, true)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fast.single_calls_for("NOK", "JPY"),
        0,
        "the skipped provider is not asked"
    );
}

/// Sure: test/models/exchange_rate_test.rb: "keyless fallback outside a request, as in a sync job, keeps the retries"
///
/// The retries themselves live in the HTTP client of the provider, which the fakes do not have. This
/// checks what the lookup chooses: outside a request the configured provider is asked, not the
/// one-try fallback.
#[tokio::test]
async fn keyless_fallback_outside_a_request_as_in_a_sync_job_keeps_the_retries() {
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    let fast = FakeRates::new("frankfurter");
    fast.single("SEK", "JPY", Err(fail(ErrorKind::Unreachable, "timeout")));
    main.single("SEK", "JPY", ok_single(today(), "SEK", "JPY", dec!(14.2)));
    let providers = keyless(&main, &fast);

    let found = find_or_fetch_rate(&db, &providers, "SEK", "JPY", today(), true, false)
        .await
        .unwrap()
        .expect("SEK/JPY is found");

    assert_eq!(found.rate, dec!(14.2));
    assert_eq!(fast.single_calls_for("SEK", "JPY"), 0);
}

/// Sure: test/models/exchange_rate_test.rb: "keyless fallback records a direct quote under Frankfurter, so later lookups keep it"
#[tokio::test]
async fn keyless_fallback_records_a_direct_quote_under_frankfurter_so_later_lookups_keep_it() {
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    let fast = FakeRates::new("frankfurter");
    main.single("SEK", "NOK", ok_single(today(), "SEK", "NOK", dec!(0.95)));
    let providers = keyless(&main, &fast);

    find_or_fetch_rate(&db, &providers, "SEK", "NOK", today(), true, false)
        .await
        .unwrap();
    let pair = ExchangeRatePair::find_by_pair(&db, "SEK", "NOK")
        .await
        .unwrap()
        .expect("the pair row exists");

    assert_eq!(pair.provider_name.as_deref(), Some("frankfurter"));
    assert!(pair.quoted_directly);
}

/// Sure: test/models/exchange_rate_test.rb: "finds rate in DB"
#[tokio::test]
async fn finds_rate_in_db() {
    let db = test_db().await;
    fixtures(&db).await.unwrap();
    let main = FakeRates::new("frankfurter");
    let providers = providers(&main, None, "frankfurter");

    let found = find_or_fetch_rate(&db, &providers, "EUR", "GBP", today(), true, false)
        .await
        .unwrap()
        .expect("the stored rate is found");

    assert_eq!(found.rate, dec!(1.0986));
    assert_eq!(found.date, today());
    assert_eq!(
        main.single_calls_for("EUR", "GBP"),
        0,
        "the provider is not asked"
    );
}

/// Sure: test/models/exchange_rate_test.rb: "fetches rate from provider without cache"
#[tokio::test]
async fn fetches_rate_from_provider_without_cache() {
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    main.single("USD", "EUR", ok_single(today(), "USD", "EUR", dec!(1.2)));
    let providers = providers(&main, None, "frankfurter");

    let found = find_or_fetch_rate(&db, &providers, "USD", "EUR", today(), false, false)
        .await
        .unwrap()
        .expect("the provider's rate is returned");

    assert_eq!(found.rate, dec!(1.2));
    assert_eq!(count_rates(&db).await, 0);
}

/// Sure: test/models/exchange_rate_test.rb: "fetches rate from provider with cache"
#[tokio::test]
async fn fetches_rate_from_provider_with_cache() {
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    main.single("USD", "EUR", ok_single(today(), "USD", "EUR", dec!(1.2)));
    let providers = providers(&main, None, "frankfurter");

    let found = find_or_fetch_rate(&db, &providers, "USD", "EUR", today(), true, false)
        .await
        .unwrap()
        .expect("the provider's rate is returned");

    assert_eq!(found.rate, dec!(1.2));
    assert_eq!(count_rates(&db).await, 1);
    assert!(
        ExchangeRatePair::find_by_pair(&db, "USD", "EUR")
            .await
            .unwrap()
            .is_none(),
        "a USD pair is never recorded as quoted"
    );
}

/// Sure: test/models/exchange_rate_test.rb: "records that the provider answered a pair with neither side USD"
#[tokio::test]
async fn records_that_the_provider_answered_a_pair_with_neither_side_usd() {
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    main.single("KZT", "RUB", ok_single(today(), "KZT", "RUB", dec!(0.16)));
    let providers = providers(&main, None, "frankfurter");

    find_or_fetch_rate(&db, &providers, "KZT", "RUB", today(), true, false)
        .await
        .unwrap();

    let pair = ExchangeRatePair::find_by_pair(&db, "KZT", "RUB")
        .await
        .unwrap()
        .expect("the pair row exists");
    assert!(pair.quoted_directly);
}

/// Sure: test/models/exchange_rate_test.rb: "a rate fetched and stored is passed to the balance refresh"
///
/// The refresh is queued as a `rsure_jobs` row, so the job's arguments are what the test reads.
#[tokio::test]
async fn a_rate_fetched_and_stored_is_passed_to_the_balance_refresh() {
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    main.single("USD", "EUR", ok_single(today(), "USD", "EUR", dec!(1.2)));
    let providers = providers(&main, None, "frankfurter");

    find_or_fetch_rate(&db, &providers, "USD", "EUR", today(), true, false)
        .await
        .unwrap();

    let stored_at: chrono::NaiveDateTime = sqlx::query_scalar(
        "SELECT created_at FROM exchange_rates WHERE from_currency = 'USD' AND to_currency = 'EUR'",
    )
    .fetch_one(&*db)
    .await
    .unwrap();
    let args: serde_json::Value = sqlx::query_scalar("SELECT args FROM rsure_jobs WHERE name = $1")
        .bind(JOB)
        .fetch_one(&*db)
        .await
        .unwrap();
    let refreshed: Vec<StoredRate> = serde_json::from_value(args).unwrap();
    assert_eq!(
        refreshed,
        vec![StoredRate {
            from: "USD".to_string(),
            to: "EUR".to_string(),
            date: today(),
            stored_at: Some(stored_at),
        }]
    );

    find_or_fetch_rate(&db, &providers, "USD", "EUR", today(), true, false)
        .await
        .unwrap();
    assert_eq!(
        count_jobs(&db).await,
        1,
        "a rate already stored is not refreshed again"
    );
}

/// Sure: test/models/exchange_rate_test.rb: "a refresh that cannot be queued still returns the fetched rate"
///
/// The queue is made to fail by dropping `rsure_jobs` in this test's own database.
#[tokio::test]
async fn a_refresh_that_cannot_be_queued_still_returns_the_fetched_rate() {
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    main.single("USD", "EUR", ok_single(today(), "USD", "EUR", dec!(1.2)));
    let providers = providers(&main, None, "frankfurter");
    sqlx::query("DROP TABLE rsure_jobs")
        .execute(&*db)
        .await
        .unwrap();
    let logs_before = count_exchange_rate_logs(&db).await;

    let found = find_or_fetch_rate(&db, &providers, "USD", "EUR", today(), true, false)
        .await
        .unwrap()
        .expect("the fetched rate is returned");

    assert_eq!(found.rate, dec!(1.2));
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM exchange_rates WHERE from_currency = 'USD' AND to_currency = 'EUR')"
        )
        .fetch_one(&*db)
        .await
        .unwrap(),
        "the rate is stored before the refresh is queued"
    );
    assert_eq!(count_exchange_rate_logs(&db).await, logs_before + 1);
}

/// Sure: test/models/exchange_rate_test.rb: "a refresh the queue adapter rejects is logged"
///
/// The adapter's rejection is the same failure as a refused insert into the queue, so this uses the
/// same way of failing the queue as the test above.
#[tokio::test]
async fn a_refresh_the_queue_adapter_rejects_is_logged() {
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    main.single("USD", "EUR", ok_single(today(), "USD", "EUR", dec!(1.2)));
    let providers = providers(&main, None, "frankfurter");
    sqlx::query("DROP TABLE rsure_jobs")
        .execute(&*db)
        .await
        .unwrap();
    let logs_before = count_exchange_rate_logs(&db).await;

    let found = find_or_fetch_rate(&db, &providers, "USD", "EUR", today(), true, false)
        .await
        .unwrap()
        .expect("the fetched rate is returned");

    assert_eq!(found.rate, dec!(1.2));
    assert_eq!(count_exchange_rate_logs(&db).await, logs_before + 1);
}

/// Sure: test/models/exchange_rate_test.rb: "returns nil on provider error"
#[tokio::test]
async fn returns_nil_on_provider_error() {
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    main.single("USD", "EUR", Err(fail(ErrorKind::Http(500), "Test error")));
    let providers = providers(&main, None, "frankfurter");

    assert!(
        find_or_fetch_rate(&db, &providers, "USD", "EUR", today(), true, false)
            .await
            .unwrap()
            .is_none()
    );
}

/// Sure: test/models/exchange_rate_test.rb: "caches the latest cross on its shared observation date"
#[tokio::test]
async fn caches_the_latest_cross_on_its_shared_observation_date() {
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    let date = today();
    let common_date = date - TimeDelta::days(1);
    main.single("KZT", "RUB", Err(fail(ErrorKind::NotFound, "no KZT/RUB")));
    main.range(
        "KZT",
        "USD",
        Ok(vec![
            rate(common_date, "KZT", "USD", dec!(0.002)),
            rate(date, "KZT", "USD", dec!(0.0022)),
        ]),
    );
    main.range(
        "USD",
        "RUB",
        Ok(vec![rate(common_date, "USD", "RUB", dec!(80))]),
    );
    let providers = providers(&main, None, "frankfurter");

    let found = find_or_fetch_rate(&db, &providers, "KZT", "RUB", date, true, false)
        .await
        .unwrap()
        .expect("the cross is derived");

    assert_eq!(found.rate, dec!(0.16));
    let stored: Vec<(NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT date, rate FROM exchange_rates WHERE from_currency = 'KZT' AND to_currency = 'RUB'",
    )
    .fetch_all(&*db)
    .await
    .unwrap();
    assert_eq!(stored, vec![(common_date, dec!(0.16))]);
}

/// Sure: test/models/exchange_rate_test.rb: "does not ask Yahoo for the USD legs when its single lookup failed on authentication"
///
/// Sure's Yahoo runs its single lookup through `fetch_exchange_rates`, so its "once" is the single
/// lookup here: `fetch_exchange_rate` is asked once and no USD leg is requested.
#[tokio::test]
async fn does_not_ask_yahoo_for_the_usd_legs_when_its_single_lookup_failed_on_authentication() {
    let db = test_db().await;
    let yahoo = FakeRates::new("yahoo_finance");
    yahoo.single(
        "KZT",
        "RUB",
        Err(fail(ErrorKind::Authentication, "no crumb")),
    );
    let providers = providers(&yahoo, None, "yahoo_finance");

    assert!(
        find_or_fetch_rate(&db, &providers, "KZT", "RUB", today(), true, false)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(yahoo.single_calls_for("KZT", "RUB"), 1);
    assert!(yahoo.range_calls().is_empty());
}

/// Sure: test/models/exchange_rate_test.rb: "asks for the USD legs once for a pair the provider lacks in every form"
#[tokio::test]
async fn asks_for_the_usd_legs_once_for_a_pair_the_provider_lacks_in_every_form() {
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    main.single("KZA", "RUA", Err(fail(ErrorKind::NotFound, "no KZT/RUB")));
    main.range("KZA", "USD", Err(fail(ErrorKind::NotFound, "no KZT/USD")));
    let providers = providers(&main, None, "frankfurter");

    for _ in 0..2 {
        assert!(
            find_or_fetch_rate(&db, &providers, "KZA", "RUA", today(), true, false)
                .await
                .unwrap()
                .is_none()
        );
    }

    assert_eq!(main.single_calls_for("KZA", "RUA"), 2);
    let legs = main
        .range_calls()
        .into_iter()
        .filter(|(from, to, _, _)| from == "KZA" && to == "USD")
        .count();
    assert_eq!(legs, 1, "the miss is remembered after the first lookup");
}

/// Sure: test/models/exchange_rate_test.rb: "returns a derived rate without storing it when cache is false"
#[tokio::test]
async fn returns_a_derived_rate_without_storing_it_when_cache_is_false() {
    let db = test_db().await;
    let main = FakeRates::new("frankfurter");
    let date = today();
    main.single("KZY", "RUY", Err(fail(ErrorKind::NotFound, "no KZT/RUB")));
    main.range(
        "KZY",
        "USD",
        Ok(vec![rate(date, "KZY", "USD", dec!(0.002))]),
    );
    main.range("USD", "RUY", Ok(vec![rate(date, "USD", "RUY", dec!(80))]));
    let providers = providers(&main, None, "frankfurter");

    let found = find_or_fetch_rate(&db, &providers, "KZY", "RUY", date, false, false)
        .await
        .unwrap()
        .expect("the cross is derived");

    assert_eq!(found.rate, dec!(0.16));
    assert_eq!(count_rates(&db).await, 0);
    assert_eq!(
        main.range_calls(),
        vec![
            (
                "KZY".to_string(),
                "USD".to_string(),
                date - TimeDelta::days(5),
                date
            ),
            (
                "USD".to_string(),
                "RUY".to_string(),
                date - TimeDelta::days(5),
                date
            ),
        ]
    );
}

/// Sure: test/models/exchange_rate_test.rb: "does not derive and cache a pair the provider has quoted before when it fails"
#[tokio::test]
async fn does_not_derive_and_cache_a_pair_the_provider_has_quoted_before_when_it_fails() {
    let db = test_db().await;
    ExchangeRatePair::record_direct_quote(&db, "KZZ", "RUZ", "frankfurter")
        .await
        .unwrap();
    let main = FakeRates::new("frankfurter");
    main.single("KZZ", "RUZ", Err(fail(ErrorKind::Unreachable, "timeout")));
    let providers = providers(&main, None, "frankfurter");

    assert!(
        find_or_fetch_rate(&db, &providers, "KZZ", "RUZ", today(), true, false)
            .await
            .unwrap()
            .is_none()
    );
    assert!(main.range_calls().is_empty(), "no USD leg is requested");
    assert_eq!(count_rates(&db).await, 0);
}

/// Sure: test/models/exchange_rate_test.rb: "reuses nearest cached rate within lookback window instead of calling provider"
#[tokio::test]
async fn reuses_nearest_cached_rate_within_lookback_window_instead_of_calling_provider() {
    let db = test_db().await;
    let friday = days_ago(1);
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ('USD', 'JPY', $1, 150.5, now(), now())",
    )
    .bind(friday)
    .execute(&*db)
    .await
    .unwrap();
    let main = FakeRates::new("frankfurter");
    let providers = providers(&main, None, "frankfurter");

    let result = find_or_fetch_rate(&db, &providers, "USD", "JPY", today(), true, false)
        .await
        .unwrap()
        .expect("the nearest rate is found");

    assert_eq!(result.rate, dec!(150.5));
    assert_eq!(result.date, friday);
    assert_eq!(main.single_calls_for("USD", "JPY"), 0);
}

/// Sure: test/models/exchange_rate_test.rb: "does not reuse cached rate outside lookback window"
#[tokio::test]
async fn does_not_reuse_cached_rate_outside_lookback_window() {
    let db = test_db().await;
    let old_date = days_ago(6);
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ('USD', 'JPY', $1, 140.0, now(), now())",
    )
    .bind(old_date)
    .execute(&*db)
    .await
    .unwrap();
    let main = FakeRates::new("frankfurter");
    main.single("USD", "JPY", ok_single(today(), "USD", "JPY", dec!(155.0)));
    let providers = providers(&main, None, "frankfurter");

    let result = find_or_fetch_rate(&db, &providers, "USD", "JPY", today(), true, false)
        .await
        .unwrap()
        .expect("the provider's rate is returned");

    assert_eq!(result.rate, dec!(155.0));
}
