//! `ExchangeRate::UsdCross`, ported from `test/models/exchange_rate/usd_cross_test.rb`. Each test
//! uses its own currency pair because the miss cache is process-wide.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{NaiveDate, TimeDelta};
use kernel::db::Db;
use kernel::models::ExchangeRatePair;
use kernel::test_support::test_db;
use market_data::cache;
use market_data::exchange_rates::usd_cross::{MISS_TTL, UsdCross};
use market_data::provider::{ErrorKind, ExchangeRateProvider, ProviderError, ProviderResult, Rate};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

/// A provider that answers each pair from a queue of canned answers (the last answer repeats)
/// and records every call.
/// The canned answers of one pair, oldest first.
type Answers = VecDeque<ProviderResult<Vec<Rate>>>;

struct FakeRates {
    name: &'static str,
    usd_cross: bool,
    answers: Mutex<HashMap<(String, String), Answers>>,
    calls: Mutex<Vec<(String, String)>>,
}

impl FakeRates {
    fn new(name: &'static str) -> Arc<Self> {
        Self::with_usd_cross(name, true)
    }

    fn with_usd_cross(name: &'static str, usd_cross: bool) -> Arc<Self> {
        Arc::new(Self {
            name,
            usd_cross,
            answers: Mutex::new(HashMap::new()),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn answer(&self, from: &str, to: &str, answer: ProviderResult<Vec<Rate>>) {
        self.answers
            .lock()
            .unwrap()
            .entry((from.to_string(), to.to_string()))
            .or_default()
            .push_back(answer);
    }

    fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap().clone()
    }

    fn calls_for(&self, from: &str, to: &str) -> usize {
        self.calls()
            .iter()
            .filter(|(f, t)| f == from && t == to)
            .count()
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
        self.fetch_exchange_rates(from, to, date, date)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| ProviderError::new(self.name, ErrorKind::NotFound, "no rate"))
    }

    async fn fetch_exchange_rates(
        &self,
        from: &str,
        to: &str,
        _start_date: NaiveDate,
        _end_date: NaiveDate,
    ) -> ProviderResult<Vec<Rate>> {
        self.calls
            .lock()
            .unwrap()
            .push((from.to_string(), to.to_string()));
        let mut answers = self.answers.lock().unwrap();
        let answer = answers
            .get_mut(&(from.to_string(), to.to_string()))
            .and_then(|queue| {
                if queue.len() > 1 {
                    queue.pop_front()
                } else {
                    queue.front().cloned()
                }
            });
        answer.unwrap_or_else(|| {
            Err(ProviderError::new(
                self.name,
                ErrorKind::NotFound,
                "no canned answer",
            ))
        })
    }

    fn usd_cross(&self) -> bool {
        self.usd_cross
    }
}

fn day1() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 10, 19).unwrap()
}

fn day2() -> NaiveDate {
    day1() + TimeDelta::days(1)
}

fn rate(date: NaiveDate, from: &str, to: &str, value: Decimal) -> Rate {
    Rate {
        date,
        from: from.to_string(),
        to: to.to_string(),
        rate: value,
    }
}

fn ok(rates: Vec<Rate>) -> ProviderResult<Vec<Rate>> {
    Ok(rates)
}

fn fail(kind: ErrorKind, message: &str) -> ProviderResult<Vec<Rate>> {
    Err(ProviderError::new("frankfurter", kind, message))
}

async fn cross_rates(
    db: &Db,
    provider: &Arc<FakeRates>,
    from: &str,
    to: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    error: Option<&ProviderError>,
) -> Vec<Rate> {
    let provider: Arc<dyn ExchangeRateProvider> = provider.clone();
    UsdCross::new(provider, db.clone())
        .rates(from, to, start_date, end_date, error)
        .await
}

fn miss_key(provider: &str, from: &str, to: &str, start: NaiveDate, end: NaiveDate) -> String {
    format!("usd_cross_miss:{provider}:{from}:{to}:{start}:{end}")
}

async fn count_debug_entries(db: &Db, level: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM debug_log_entries WHERE category = 'exchange_rates' AND level = $1",
    )
    .bind(level)
    .fetch_one(db)
    .await
    .unwrap()
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "multiplies only USD legs observed on the same date, in date order"
#[tokio::test]
async fn multiplies_only_usd_legs_observed_on_the_same_date_in_date_order() {
    let db = test_db().await;
    let day3 = day2() + TimeDelta::days(1);
    let provider = FakeRates::new("frankfurter");
    provider.answer(
        "KZT",
        "USD",
        ok(vec![
            rate(day3, "KZT", "USD", dec!(0.003)),
            rate(day2(), "KZT", "USD", dec!(0.0022)),
            rate(day1(), "KZT", "USD", dec!(0.002)),
        ]),
    );
    provider.answer(
        "USD",
        "RUB",
        ok(vec![
            rate(day3, "USD", "RUB", dec!(90)),
            rate(day1(), "USD", "RUB", dec!(80)),
        ]),
    );
    let direct = ProviderError::new("frankfurter", ErrorKind::NotFound, "no KZT/RUB");

    let rates = cross_rates(&db, &provider, "KZT", "RUB", day1(), day3, Some(&direct)).await;

    assert_eq!(
        rates.iter().map(|r| r.date).collect::<Vec<_>>(),
        vec![day1(), day3]
    );
    assert_eq!(
        rates.iter().map(|r| r.rate).collect::<Vec<_>>(),
        vec![dec!(0.16), dec!(0.27)]
    );
    assert_eq!(
        (rates[0].from.as_str(), rates[0].to.as_str()),
        ("KZT", "RUB")
    );

    let (source, direct_error): (String, Option<String>) = sqlx::query_as(
        "SELECT source, metadata->>'direct_error' FROM debug_log_entries
         WHERE category = 'exchange_rates' AND level = 'info' ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(source, "ExchangeRate::UsdCross");
    assert_eq!(direct_error.as_deref(), Some("no KZT/RUB"));
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "skips a product that rounds to a zero rate"
#[tokio::test]
async fn skips_a_product_that_rounds_to_a_zero_rate() {
    let db = test_db().await;
    let provider = FakeRates::new("frankfurter");
    provider.answer(
        "AAA",
        "USD",
        ok(vec![rate(day1(), "AAA", "USD", dec!(0.0000001))]),
    );
    provider.answer(
        "USD",
        "BBB",
        ok(vec![rate(day1(), "USD", "BBB", dec!(0.000001))]),
    );

    let rates = cross_rates(&db, &provider, "AAA", "BBB", day1(), day1(), None).await;

    assert!(rates.is_empty());
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "is empty without asking the provider when it is rate limiting or rejecting requests"
#[tokio::test]
async fn is_empty_without_asking_the_provider_when_it_is_rate_limiting_or_rejecting_requests() {
    let db = test_db().await;
    let provider = FakeRates::new("frankfurter");

    for kind in [ErrorKind::RateLimit, ErrorKind::Authentication] {
        let error = ProviderError::new("frankfurter", kind, "provider failing");
        let rates = cross_rates(&db, &provider, "KZT", "GEL", day1(), day2(), Some(&error)).await;
        assert!(rates.is_empty());
    }
    assert!(provider.calls().is_empty());
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "skips days before the first USD rate"
#[tokio::test]
async fn skips_days_before_the_first_usd_rate() {
    let db = test_db().await;
    let provider = FakeRates::new("frankfurter");
    provider.answer(
        "KZT",
        "USD",
        ok(vec![
            rate(day1(), "KZT", "USD", dec!(0.002)),
            rate(day2(), "KZT", "USD", dec!(0.0022)),
        ]),
    );
    provider.answer("USD", "UZS", ok(vec![rate(day2(), "USD", "UZS", dec!(80))]));

    let rates = cross_rates(&db, &provider, "KZT", "UZS", day1(), day2(), None).await;

    assert_eq!(
        rates.iter().map(|r| r.date).collect::<Vec<_>>(),
        vec![day2()]
    );
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "is empty without asking the provider when a side is USD"
#[tokio::test]
async fn is_empty_without_asking_the_provider_when_a_side_is_usd() {
    let db = test_db().await;
    let provider = FakeRates::new("frankfurter");

    assert!(
        cross_rates(&db, &provider, "USD", "RUB", day1(), day2(), None)
            .await
            .is_empty()
    );
    assert!(
        cross_rates(&db, &provider, "RUB", "USD", day1(), day2(), None)
            .await
            .is_empty()
    );
    assert!(provider.calls().is_empty());
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "is empty without asking a provider that cannot quote both USD legs"
#[tokio::test]
async fn is_empty_without_asking_a_provider_that_cannot_quote_both_usd_legs() {
    let db = test_db().await;
    let provider = FakeRates::with_usd_cross("frankfurter", false);

    assert!(
        cross_rates(&db, &provider, "RUB", "KZT", day1(), day2(), None)
            .await
            .is_empty()
    );
    assert!(provider.calls().is_empty());
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "is empty without asking the provider for a pair it has quoted before"
#[tokio::test]
async fn is_empty_without_asking_the_provider_for_a_pair_it_has_quoted_before() {
    let db = test_db().await;
    ExchangeRatePair::record_direct_quote(&db, "KZT", "BYN", "frankfurter")
        .await
        .unwrap();
    let provider = FakeRates::new("frankfurter");
    let error = ProviderError::new("frankfurter", ErrorKind::NotFound, "timeout");

    let rates = cross_rates(&db, &provider, "KZT", "BYN", day1(), day2(), Some(&error)).await;

    assert!(rates.is_empty());
    assert!(provider.calls().is_empty());
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "is empty when the first leg fails, without fetching the second, and logs the leg"
#[tokio::test]
async fn is_empty_when_the_first_leg_fails_without_fetching_the_second_and_logs_the_leg() {
    let db = test_db().await;
    let provider = FakeRates::new("frankfurter");
    provider.answer("KZT", "USD", fail(ErrorKind::NotFound, "no pair"));

    let before = count_debug_entries(&db, "warn").await;
    let rates = cross_rates(&db, &provider, "KZT", "MNT", day1(), day2(), None).await;

    assert!(rates.is_empty());
    assert_eq!(count_debug_entries(&db, "warn").await - before, 1);
    assert_eq!(provider.calls_for("USD", "MNT"), 0);

    let (from, to, error): (String, String, String) = sqlx::query_as(
        "SELECT metadata->>'from', metadata->>'to', metadata->>'error' FROM debug_log_entries
         WHERE category = 'exchange_rates' ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(
        (from.as_str(), to.as_str(), error.as_str()),
        ("KZT", "USD", "no pair")
    );
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "does not ask again for a pair whose first leg just failed, nor log it again"
#[tokio::test]
async fn does_not_ask_again_for_a_pair_whose_first_leg_just_failed_nor_log_it_again() {
    let db = test_db().await;
    let provider = FakeRates::new("frankfurter");
    provider.answer("KZT", "USD", fail(ErrorKind::NotFound, "no pair"));

    assert!(
        cross_rates(&db, &provider, "KZT", "ARS", day1(), day2(), None)
            .await
            .is_empty()
    );
    let logged = count_debug_entries(&db, "warn").await;

    assert!(
        cross_rates(&db, &provider, "KZT", "ARS", day1(), day2(), None)
            .await
            .is_empty()
    );
    assert_eq!(provider.calls_for("KZT", "USD"), 1);
    assert_eq!(count_debug_entries(&db, "warn").await, logged);
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "does not let a miss for other dates hide the pair"
#[tokio::test]
async fn does_not_let_a_miss_for_other_dates_hide_the_pair() {
    let db = test_db().await;
    let old_day = NaiveDate::from_ymd_opt(2010, 1, 4).unwrap();
    let provider = FakeRates::new("frankfurter");
    provider.answer("KZT", "USD", ok(vec![]));
    provider.answer(
        "KZT",
        "USD",
        ok(vec![rate(day1(), "KZT", "USD", dec!(0.002))]),
    );
    provider.answer("USD", "ISK", ok(vec![rate(day1(), "USD", "ISK", dec!(80))]));

    assert!(
        cross_rates(&db, &provider, "KZT", "ISK", old_day, old_day, None)
            .await
            .is_empty()
    );
    assert_eq!(
        cross_rates(&db, &provider, "KZT", "ISK", day1(), day1(), None)
            .await
            .len(),
        1
    );
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "remembers a pair whose second leg has no rates"
#[tokio::test]
async fn remembers_a_pair_whose_second_leg_has_no_rates() {
    let db = test_db().await;
    let provider = FakeRates::new("frankfurter");
    provider.answer(
        "KZT",
        "USD",
        ok(vec![rate(day1(), "KZT", "USD", dec!(0.002))]),
    );
    provider.answer("USD", "PKR", fail(ErrorKind::NotFound, "no pair"));

    for _ in 0..2 {
        assert!(
            cross_rates(&db, &provider, "KZT", "PKR", day1(), day2(), None)
                .await
                .is_empty()
        );
    }
    assert_eq!(provider.calls_for("USD", "PKR"), 1);
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "asks again once the remembered miss expires, and a later success is derived"
///
/// The expiry of `MISS_TTL` is simulated by deleting the remembered miss, since the test does not
/// travel in time; the TTL itself is checked by the constant below.
#[tokio::test]
async fn asks_again_once_the_remembered_miss_expires_and_a_later_success_is_derived() {
    assert_eq!(MISS_TTL, std::time::Duration::from_secs(3600));
    let db = test_db().await;
    let provider = FakeRates::new("frankfurter");
    provider.answer("KZT", "USD", fail(ErrorKind::NotFound, "down"));
    provider.answer(
        "KZT",
        "USD",
        ok(vec![rate(day1(), "KZT", "USD", dec!(0.002))]),
    );
    provider.answer("USD", "TRY", ok(vec![rate(day1(), "USD", "TRY", dec!(80))]));

    assert!(
        cross_rates(&db, &provider, "KZT", "TRY", day1(), day2(), None)
            .await
            .is_empty()
    );
    cache::delete(&miss_key(
        "Provider::Frankfurter",
        "KZT",
        "TRY",
        day1(),
        day2(),
    ));

    let rates = cross_rates(&db, &provider, "KZT", "TRY", day1(), day2(), None).await;
    assert_eq!(
        rates.iter().map(|r| r.rate).collect::<Vec<_>>(),
        vec![dec!(0.16)]
    );
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "remembers a miss for its own provider and pair only"
#[tokio::test]
async fn remembers_a_miss_for_its_own_provider_and_pair_only() {
    let db = test_db().await;
    let frankfurter = FakeRates::new("frankfurter");
    frankfurter.answer("KZT", "USD", fail(ErrorKind::NotFound, "no pair"));
    let yahoo = FakeRates::new("yahoo_finance");
    yahoo.answer("KZT", "USD", fail(ErrorKind::NotFound, "no pair"));

    cross_rates(&db, &frankfurter, "KZT", "HUF", day1(), day2(), None).await;
    cross_rates(&db, &frankfurter, "KZT", "HUF", day1(), day2(), None).await;
    cross_rates(&db, &yahoo, "KZT", "HUF", day1(), day2(), None).await;
    cross_rates(&db, &yahoo, "KZT", "PYG", day1(), day2(), None).await;

    assert_eq!(frankfurter.calls_for("KZT", "USD"), 1);
    assert_eq!(yahoo.calls_for("KZT", "USD"), 2);
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "does not remember a leg that failed because the provider is rate limiting"
#[tokio::test]
async fn does_not_remember_a_leg_that_failed_because_the_provider_is_rate_limiting() {
    let db = test_db().await;
    let provider = FakeRates::new("frankfurter");
    provider.answer("KZT", "USD", fail(ErrorKind::RateLimit, "slow down"));

    for _ in 0..2 {
        assert!(
            cross_rates(&db, &provider, "KZT", "CZK", day1(), day2(), None)
                .await
                .is_empty()
        );
    }
    assert_eq!(provider.calls_for("KZT", "USD"), 2);
}

/// Sure: test/models/exchange_rate/usd_cross_test.rb: "remembers a miss when both USD legs have quotes but no shared dates"
#[tokio::test]
async fn remembers_a_miss_when_both_usd_legs_have_quotes_but_no_shared_dates() {
    let db = test_db().await;
    let provider = FakeRates::new("frankfurter");
    provider.answer(
        "KZT",
        "USD",
        ok(vec![rate(day1(), "KZT", "USD", dec!(0.002))]),
    );
    provider.answer("USD", "PLN", ok(vec![rate(day2(), "USD", "PLN", dec!(80))]));

    for _ in 0..2 {
        assert!(
            cross_rates(&db, &provider, "KZT", "PLN", day1(), day2(), None)
                .await
                .is_empty()
        );
    }
    assert_eq!(provider.calls_for("KZT", "USD"), 1);
    assert_eq!(provider.calls_for("USD", "PLN"), 1);
}

/// Not a Sure test: a derivation of a pair with no direct quote records one info entry and no
/// warning, so a support log shows the derived dates.
#[tokio::test]
async fn a_derivation_records_an_info_entry_only() {
    let db = test_db().await;
    let provider = FakeRates::new("frankfurter");
    provider.answer(
        "KZT",
        "USD",
        ok(vec![rate(day1(), "KZT", "USD", dec!(0.002))]),
    );
    provider.answer(
        "USD",
        "SGD",
        ok(vec![rate(day1(), "USD", "SGD", dec!(0.75))]),
    );

    let rates = cross_rates(&db, &provider, "KZT", "SGD", day1(), day1(), None).await;

    assert_eq!(rates.len(), 1);
    assert_eq!(count_debug_entries(&db, "warn").await, 0);
    assert_eq!(count_debug_entries(&db, "info").await, 1);
}
