//! `ExchangeRate::Importer` and `ExchangeRate.import_provider_rates`, ported from
//! `test/models/exchange_rate/importer_test.rb`. Providers are fakes that return canned rates.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{NaiveDate, TimeDelta, Utc};
use kernel::db::Db;
use kernel::models::ExchangeRatePair;
use kernel::test_support::test_db;
use market_data::cache;
use market_data::exchange_rates::importer::{
    ImportRequest, Imported, Importer, import_provider_rates,
};
use market_data::provider::{
    ErrorKind, ExchangeRateProvider, ProviderError, ProviderResult, Providers, Rate,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::json;

/// A provider that answers each pair from a queue of canned answers and records every call. The
/// last answer of a pair repeats.
/// The canned answers of one pair, oldest first.
type Answers = VecDeque<ProviderResult<Vec<Rate>>>;

struct FakeRates {
    name: &'static str,
    usd_cross: bool,
    max_history: Option<i64>,
    answers: Mutex<HashMap<(String, String), Answers>>,
    calls: Mutex<Vec<Call>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Call {
    from: String,
    to: String,
    start: NaiveDate,
    end: NaiveDate,
}

impl FakeRates {
    fn new(name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            usd_cross: true,
            max_history: None,
            answers: Mutex::new(HashMap::new()),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn with_max_history(name: &'static str, days: i64) -> Arc<Self> {
        Arc::new(Self {
            name,
            usd_cross: true,
            max_history: Some(days),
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

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn calls_for(&self, from: &str, to: &str) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| call.from == from && call.to == to)
            .collect()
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
        let rates = self.fetch_exchange_rates(from, to, date, date).await?;
        rates
            .into_iter()
            .next()
            .ok_or_else(|| ProviderError::new(self.name, ErrorKind::NotFound, "no rate"))
    }

    async fn fetch_exchange_rates(
        &self,
        from: &str,
        to: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> ProviderResult<Vec<Rate>> {
        self.calls.lock().unwrap().push(Call {
            from: from.to_string(),
            to: to.to_string(),
            start: start_date,
            end: end_date,
        });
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

    fn max_history_days(&self) -> Option<i64> {
        self.max_history
    }
}

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// `n.days.ago.to_date`.
fn days_ago(n: i64) -> NaiveDate {
    today() - TimeDelta::days(n)
}

/// `ExchangeRate::Importer::PROVISIONAL_LOOKBACK_DAYS` before `start_date`.
fn fetch_start(start_date: NaiveDate) -> NaiveDate {
    start_date - TimeDelta::days(5)
}

/// The dates `start..=end`.
fn dates(start: NaiveDate, end: NaiveDate) -> Vec<NaiveDate> {
    let mut out = Vec::new();
    let mut date = start;
    while date <= end {
        out.push(date);
        match date.succ_opt() {
            Some(next) => date = next,
            None => break,
        }
    }
    out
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

async fn import(
    db: &Db,
    fake: &Arc<FakeRates>,
    from: &str,
    to: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    clear_cache: bool,
) -> Imported {
    let provider: Arc<dyn ExchangeRateProvider> = fake.clone();
    Importer::new(
        db,
        provider,
        fake.name,
        ImportRequest {
            from: from.to_string(),
            to: to.to_string(),
            start_date,
            end_date,
            clear_cache,
        },
    )
    .import_provider_rates()
    .await
    .expect("the import completes")
}

async fn stored(db: &Db, from: &str, to: &str) -> Vec<(NaiveDate, Decimal)> {
    sqlx::query_as(
        "SELECT date, rate FROM exchange_rates
         WHERE from_currency = $1 AND to_currency = $2 ORDER BY date",
    )
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await
    .unwrap()
}

async fn stored_rates(db: &Db, from: &str, to: &str) -> Vec<Decimal> {
    stored(db, from, to)
        .await
        .into_iter()
        .map(|(_, r)| r)
        .collect()
}

async fn count_rates(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM exchange_rates")
        .fetch_one(db)
        .await
        .unwrap()
}

async fn insert_rate(db: &Db, from: &str, to: &str, date: NaiveDate, value: Decimal) {
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $5)",
    )
    .bind(from)
    .bind(to)
    .bind(date)
    .bind(value)
    .bind(now)
    .execute(db)
    .await
    .unwrap();
}

async fn insert_pair(db: &Db, from: &str, to: &str, first: Option<NaiveDate>, provider: &str) {
    let now = Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO exchange_rate_pairs
           (from_currency, to_currency, first_provider_rate_on, provider_name, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $5)",
    )
    .bind(from)
    .bind(to)
    .bind(first)
    .bind(provider)
    .bind(now)
    .execute(db)
    .await
    .unwrap();
}

async fn pair(db: &Db, from: &str, to: &str) -> ExchangeRatePair {
    ExchangeRatePair::find_by_pair(db, from, to)
        .await
        .unwrap()
        .expect("the pair row exists")
}

/// Sure: test/models/exchange_rate/importer_test.rb: "syncs missing rates from provider"
#[tokio::test]
async fn syncs_missing_rates_from_provider() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![
            rate(days_ago(2), "USD", "EUR", dec!(1.3)),
            rate(days_ago(1), "USD", "EUR", dec!(1.4)),
            rate(today(), "USD", "EUR", dec!(1.5)),
        ]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(2), today(), false).await;

    assert_eq!(
        fake.calls_for("USD", "EUR"),
        vec![Call {
            from: "USD".into(),
            to: "EUR".into(),
            start: fetch_start(days_ago(2)),
            end: today(),
        }]
    );
    assert_eq!(
        stored_rates(&db, "USD", "EUR").await,
        vec![dec!(1.3), dec!(1.4), dec!(1.5)]
    );
    assert!(!pair(&db, "USD", "EUR").await.quoted_directly);
}

/// Sure: test/models/exchange_rate/importer_test.rb: "records that the provider answered a pair with neither side USD"
#[tokio::test]
async fn records_that_the_provider_answered_a_pair_with_neither_side_usd() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "KZT",
        "UZS",
        ok(vec![rate(today(), "KZT", "UZS", dec!(0.16))]),
    );

    import(&db, &fake, "KZT", "UZS", today(), today(), false).await;

    assert!(pair(&db, "KZT", "UZS").await.quoted_directly);
}

/// Sure: test/models/exchange_rate/importer_test.rb: "syncs diff when some rates already exist"
#[tokio::test]
async fn syncs_diff_when_some_rates_already_exist() {
    let db = test_db().await;
    insert_rate(&db, "USD", "EUR", days_ago(3), dec!(1.2)).await;
    insert_rate(&db, "USD", "EUR", days_ago(2), dec!(1.25)).await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![rate(days_ago(1), "USD", "EUR", dec!(1.3))]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(3), today(), false).await;

    assert_eq!(
        fake.calls_for("USD", "EUR")[0].start,
        fetch_start(days_ago(1))
    );
    assert_eq!(
        stored_rates(&db, "USD", "EUR").await,
        vec![dec!(1.2), dec!(1.25), dec!(1.3), dec!(1.3)]
    );
}

/// Sure: test/models/exchange_rate/importer_test.rb: "passes only the rates it newly stored to the balance refresh"
#[tokio::test]
async fn passes_only_the_rates_it_newly_stored_to_the_balance_refresh() {
    let db = test_db().await;
    let yesterday = days_ago(1);
    insert_rate(&db, "USD", "EUR", yesterday, dec!(1.3)).await;
    insert_rate(
        &db,
        "EUR",
        "USD",
        yesterday,
        (Decimal::ONE / dec!(1.3)).round_dp(12),
    )
    .await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![
            rate(yesterday, "USD", "EUR", dec!(1.35)),
            rate(today(), "USD", "EUR", dec!(1.4)),
        ]),
    );

    let imported = import(&db, &fake, "USD", "EUR", yesterday, today(), true).await;

    assert_eq!(
        stored(&db, "USD", "EUR").await.first().map(|(_, r)| *r),
        Some(dec!(1.35)),
        "precondition: the existing row was corrected, not left alone"
    );
    let mut inserted: Vec<(String, String, NaiveDate)> = imported
        .inserted
        .iter()
        .map(|rate| (rate.from.clone(), rate.to.clone(), rate.date))
        .collect();
    inserted.sort();
    assert_eq!(
        inserted,
        vec![
            ("EUR".to_string(), "USD".to_string(), today()),
            ("USD".to_string(), "EUR".to_string(), today()),
        ]
    );
    for rate in &imported.inserted {
        let created_at: chrono::NaiveDateTime = sqlx::query_scalar(
            "SELECT created_at FROM exchange_rates
             WHERE from_currency = $1 AND to_currency = $2 AND date = $3",
        )
        .bind(&rate.from)
        .bind(&rate.to)
        .bind(rate.date)
        .fetch_one(&*db)
        .await
        .unwrap();
        assert_eq!(
            rate.stored_at,
            Some(created_at),
            "each rate carries the time it was stored"
        );
    }
}

/// Sure: test/models/exchange_rate/importer_test.rb: "a refresh that cannot be queued is logged and the import completes"
///
/// The queue is made unavailable by renaming its table in this test's own database, so the
/// balance refresh's enqueue fails and is logged; the rates are still stored.
#[tokio::test]
async fn a_refresh_that_cannot_be_queued_is_logged_and_the_import_completes() {
    let db = test_db().await;
    sqlx::query("ALTER TABLE rsure_jobs RENAME TO rsure_jobs_unavailable")
        .execute(&*db)
        .await
        .unwrap();
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![rate(today(), "USD", "EUR", dec!(1.4))]),
    );

    let before = count_debug_entries(&db, "exchange_rates").await;
    import(&db, &fake, "USD", "EUR", today(), today(), true).await;
    assert_eq!(count_debug_entries(&db, "exchange_rates").await - before, 1);

    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM exchange_rates
         WHERE from_currency = 'USD' AND to_currency = 'EUR' AND date = $1)",
    )
    .bind(today())
    .fetch_one(&*db)
    .await
    .unwrap();
    assert!(exists);
}

async fn count_debug_entries(db: &Db, category: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM debug_log_entries WHERE category = $1")
        .bind(category)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Sure: test/models/exchange_rate/importer_test.rb: "no provider calls when all rates exist"
#[tokio::test]
async fn no_provider_calls_when_all_rates_exist() {
    let db = test_db().await;
    for (idx, date) in (0..4).map(|i| (i, days_ago(3 - i))) {
        insert_rate(
            &db,
            "USD",
            "EUR",
            date,
            dec!(1.2) + Decimal::from(idx) * dec!(0.01),
        )
        .await;
    }
    let fake = FakeRates::new("frankfurter");

    import(&db, &fake, "USD", "EUR", days_ago(3), today(), false).await;

    assert!(fake.calls().is_empty());
}

/// Sure: test/models/exchange_rate/importer_test.rb: "full upsert if clear_cache is true"
#[tokio::test]
async fn full_upsert_if_clear_cache_is_true() {
    let db = test_db().await;
    for offset in 0..=2 {
        insert_rate(&db, "USD", "EUR", days_ago(2 - offset), dec!(1.0)).await;
    }
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![
            rate(days_ago(2), "USD", "EUR", dec!(1.3)),
            rate(days_ago(1), "USD", "EUR", dec!(1.4)),
            rate(today(), "USD", "EUR", dec!(1.5)),
        ]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(2), today(), true).await;

    assert_eq!(
        stored_rates(&db, "USD", "EUR").await,
        vec![dec!(1.3), dec!(1.4), dec!(1.5)]
    );
}

/// Sure: test/models/exchange_rate/importer_test.rb: "clear_cache carries the provider rate over the dates it skips instead of keeping stale rates"
#[tokio::test]
async fn clear_cache_carries_the_provider_rate_over_the_dates_it_skips_instead_of_keeping_stale_rates()
 {
    let db = test_db().await;
    for offset in 0..=2 {
        insert_rate(&db, "USD", "EUR", days_ago(2 - offset), dec!(1.0)).await;
    }
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![
            rate(days_ago(2), "USD", "EUR", dec!(1.3)),
            rate(today(), "USD", "EUR", dec!(1.5)),
        ]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(2), today(), true).await;

    assert_eq!(
        stored_rates(&db, "USD", "EUR").await,
        vec![dec!(1.3), dec!(1.3), dec!(1.5)]
    );
}

/// Sure: test/models/exchange_rate/importer_test.rb: "clear_cache keeps stored rates from before the provider's first rate"
#[tokio::test]
async fn clear_cache_keeps_stored_rates_from_before_the_providers_first_rate() {
    let db = test_db().await;
    insert_rate(&db, "USD", "EUR", days_ago(10), dec!(0.9)).await;
    insert_rate(&db, "USD", "EUR", days_ago(9), dec!(0.95)).await;
    insert_rate(&db, "USD", "EUR", days_ago(1), dec!(1.0)).await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![
            rate(days_ago(1), "USD", "EUR", dec!(1.3)),
            rate(today(), "USD", "EUR", dec!(1.5)),
        ]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(10), today(), true).await;

    let rates: HashMap<NaiveDate, Decimal> = stored(&db, "USD", "EUR").await.into_iter().collect();
    assert_eq!(rates[&days_ago(10)], dec!(0.9));
    assert_eq!(rates[&days_ago(9)], dec!(0.95));
    assert_eq!(rates[&days_ago(8)], dec!(0.95));
    assert_eq!(rates[&days_ago(1)], dec!(1.3));
    assert_eq!(rates[&today()], dec!(1.5));
}

/// Sure: test/models/exchange_rate/importer_test.rb: "clamps end_date to today when future date is provided"
#[tokio::test]
async fn clamps_end_date_to_today_when_future_date_is_provided() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![rate(today(), "USD", "EUR", dec!(1.6))]),
    );

    import(
        &db,
        &fake,
        "USD",
        "EUR",
        today(),
        today() + TimeDelta::days(3),
        false,
    )
    .await;

    assert_eq!(fake.calls_for("USD", "EUR")[0].end, today());
    // 1 forward rate + 1 inverse rate
    assert_eq!(count_rates(&db).await, 2);
}

/// Sure: test/models/exchange_rate/importer_test.rb: "upserts inverse rates alongside forward rates"
#[tokio::test]
async fn upserts_inverse_rates_alongside_forward_rates() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![rate(today(), "USD", "EUR", dec!(0.85))]),
    );

    import(&db, &fake, "USD", "EUR", today(), today(), false).await;

    let forward: Decimal = sqlx::query_scalar(
        "SELECT rate FROM exchange_rates WHERE from_currency = 'USD' AND to_currency = 'EUR' AND date = $1",
    )
    .bind(today())
    .fetch_one(&*db)
    .await
    .unwrap();
    let inverse: Decimal = sqlx::query_scalar(
        "SELECT rate FROM exchange_rates WHERE from_currency = 'EUR' AND to_currency = 'USD' AND date = $1",
    )
    .bind(today())
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(forward, dec!(0.85));
    assert_eq!(inverse, (Decimal::ONE / dec!(0.85)).round_dp(12));
}

/// Sure: test/models/exchange_rate/importer_test.rb: "fresh provider values overwrite stale DB rows within the sync window"
#[tokio::test]
async fn fresh_provider_values_overwrite_stale_db_rows_within_the_sync_window() {
    let db = test_db().await;
    insert_rate(&db, "USD", "EUR", days_ago(3), dec!(0.86)).await;
    insert_rate(&db, "USD", "EUR", days_ago(1), dec!(0.9253)).await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![
            rate(days_ago(2), "USD", "EUR", dec!(0.87)),
            rate(days_ago(1), "USD", "EUR", dec!(0.88)),
            rate(today(), "USD", "EUR", dec!(0.89)),
        ]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(3), today(), false).await;

    assert_eq!(
        stored_rates(&db, "USD", "EUR").await,
        vec![dec!(0.86), dec!(0.87), dec!(0.88), dec!(0.89)]
    );
}

/// Sure: test/models/exchange_rate/importer_test.rb: "backfills missing inverse rates when forward rates already exist"
#[tokio::test]
async fn backfills_missing_inverse_rates_when_forward_rates_already_exist() {
    let db = test_db().await;
    for (idx, date) in [days_ago(2), days_ago(1), today()].into_iter().enumerate() {
        insert_rate(
            &db,
            "USD",
            "EUR",
            date,
            dec!(0.85) + Decimal::from(idx) * dec!(0.01),
        )
        .await;
    }
    let fake = FakeRates::new("frankfurter");

    import(&db, &fake, "USD", "EUR", days_ago(2), today(), false).await;

    assert!(fake.calls().is_empty());
    let forward = stored(&db, "USD", "EUR").await;
    let inverse = stored(&db, "EUR", "USD").await;
    assert_eq!(inverse.len(), 3);
    for ((date, inv), (_, fwd)) in inverse.iter().zip(forward.iter()) {
        assert_eq!(*inv, (Decimal::ONE / fwd).round_dp(12), "inverse on {date}");
    }
}

/// Sure: test/models/exchange_rate/importer_test.rb: "logs error and imports nothing when provider returns only zero and nil rates"
///
/// A nil rate has no `Decimal` form, so the provider's nil answers are zeros here.
#[tokio::test]
async fn logs_error_and_imports_nothing_when_provider_returns_only_zero_and_nil_rates() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![
            rate(days_ago(2), "USD", "EUR", dec!(0)),
            rate(days_ago(1), "USD", "EUR", dec!(0)),
            rate(today(), "USD", "EUR", dec!(0)),
        ]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(2), today(), false).await;

    assert_eq!(fake.calls_for("USD", "EUR").len(), 1);
    assert!(stored(&db, "USD", "EUR").await.is_empty());
}

/// Sure: test/models/exchange_rate/importer_test.rb: "skips inverse rates that would round to zero"
#[tokio::test]
async fn skips_inverse_rates_that_would_round_to_zero() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "BTC",
        "XYZ",
        ok(vec![rate(today(), "BTC", "XYZ", dec!(20000000000000))]),
    );

    import(&db, &fake, "BTC", "XYZ", today(), today(), false).await;

    assert_eq!(
        stored_rates(&db, "BTC", "XYZ").await,
        vec![dec!(20000000000000)]
    );
    assert!(stored(&db, "XYZ", "BTC").await.is_empty());
}

/// Sure: test/models/exchange_rate/importer_test.rb: "imports a cross from same-day USD legs and carries the cross over a gap"
#[tokio::test]
async fn imports_a_cross_from_same_day_usd_legs_and_carries_the_cross_over_a_gap() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer("KZT", "RUB", fail(ErrorKind::NotFound, "no KZT/RUB"));
    fake.answer(
        "KZT",
        "USD",
        ok(vec![
            rate(days_ago(1), "KZT", "USD", dec!(0.002)),
            rate(today(), "KZT", "USD", dec!(0.0022)),
        ]),
    );
    fake.answer(
        "USD",
        "RUB",
        ok(vec![rate(days_ago(1), "USD", "RUB", dec!(80))]),
    );

    import(&db, &fake, "KZT", "RUB", days_ago(1), today(), false).await;

    assert_eq!(
        stored_rates(&db, "KZT", "RUB").await,
        vec![dec!(0.16), dec!(0.16)]
    );
    assert_eq!(stored(&db, "RUB", "KZT").await.len(), 2);
    assert_eq!(
        fake.calls_for("KZT", "USD")[0].start,
        fetch_start(days_ago(1))
    );
}

/// Sure: test/models/exchange_rate/importer_test.rb: "derives a pair from its USD legs when the provider answers it with no rates"
#[tokio::test]
async fn derives_a_pair_from_its_usd_legs_when_the_provider_answers_it_with_no_rates() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer("KZT", "AMD", ok(vec![]));
    fake.answer(
        "KZT",
        "USD",
        ok(vec![rate(today(), "KZT", "USD", dec!(0.002))]),
    );
    fake.answer(
        "USD",
        "AMD",
        ok(vec![rate(today(), "USD", "AMD", dec!(80))]),
    );

    import(&db, &fake, "KZT", "AMD", today(), today(), false).await;

    assert_eq!(stored_rates(&db, "KZT", "AMD").await, vec![dec!(0.16)]);
}

/// Sure: test/models/exchange_rate/importer_test.rb: "reports the direct failure when a USD leg fails too"
///
/// Partial port: Sure reports the failure to Sentry, which RSure does not have. The import's
/// observable result, nothing stored, is asserted; the failure is logged through `tracing`.
#[tokio::test]
async fn reports_the_direct_failure_when_a_usd_leg_fails_too() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer("KZT", "PYG", fail(ErrorKind::NotFound, "no KZT/PYG"));
    fake.answer("KZT", "USD", fail(ErrorKind::NotFound, "no KZT/USD"));

    import(&db, &fake, "KZT", "PYG", today(), today(), false).await;

    assert_eq!(count_rates(&db).await, 0);
}

/// Sure: test/models/exchange_rate/importer_test.rb: "does not derive a pair the provider has quoted before from its USD legs"
#[tokio::test]
async fn does_not_derive_a_pair_the_provider_has_quoted_before_from_its_usd_legs() {
    let db = test_db().await;
    ExchangeRatePair::record_direct_quote(&db, "KZT", "BYN", "frankfurter")
        .await
        .unwrap();
    let fake = FakeRates::new("frankfurter");
    fake.answer("KZT", "BYN", fail(ErrorKind::NotFound, "timeout"));

    import(&db, &fake, "KZT", "BYN", today(), today(), false).await;

    assert_eq!(fake.calls_for("KZT", "BYN").len(), 1);
    assert_eq!(count_rates(&db).await, 0);
}

/// Sure: test/models/exchange_rate/importer_test.rb: "handles rate limit error gracefully"
#[tokio::test]
async fn handles_rate_limit_error_gracefully() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        fail(ErrorKind::RateLimit, "Rate limit exceeded"),
    );

    import(&db, &fake, "USD", "EUR", today(), today(), false).await;

    assert_eq!(fake.calls_for("USD", "EUR").len(), 1);
    assert_eq!(
        count_rates(&db).await,
        0,
        "No rates should be imported on rate limit error"
    );
}

/// Sure: test/models/exchange_rate/importer_test.rb: "advances gapfill start when pair predates provider history"
#[tokio::test]
async fn advances_gapfill_start_when_pair_predates_provider_history() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok((0..=5)
            .rev()
            .enumerate()
            .map(|(idx, n)| {
                rate(
                    days_ago(n),
                    "USD",
                    "EUR",
                    dec!(1.1) + Decimal::from(idx) * dec!(0.1),
                )
            })
            .collect()),
    );

    import(&db, &fake, "USD", "EUR", days_ago(30), today(), false).await;

    let forward = stored(&db, "USD", "EUR").await;
    assert_eq!(forward.len(), 6);
    assert_eq!(forward[0].0, days_ago(5));
    assert_eq!(
        pair(&db, "USD", "EUR").await.first_provider_rate_on,
        Some(days_ago(5))
    );
}

/// Sure: test/models/exchange_rate/importer_test.rb: "pre-coverage fallback picks earliest valid provider row, skipping zero leaders"
#[tokio::test]
async fn pre_coverage_fallback_picks_earliest_valid_provider_row_skipping_zero_leaders() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![
            rate(days_ago(4), "USD", "EUR", dec!(0)),
            rate(days_ago(3), "USD", "EUR", dec!(0)),
            rate(days_ago(2), "USD", "EUR", dec!(1.3)),
            rate(days_ago(1), "USD", "EUR", dec!(1.4)),
            rate(today(), "USD", "EUR", dec!(1.5)),
        ]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(30), today(), false).await;

    assert_eq!(
        pair(&db, "USD", "EUR").await.first_provider_rate_on,
        Some(days_ago(2))
    );
}

/// Sure: test/models/exchange_rate/importer_test.rb: "first_provider_rate_on is moved earlier when provider extends backward coverage"
#[tokio::test]
async fn first_provider_rate_on_is_moved_earlier_when_provider_extends_backward_coverage() {
    let db = test_db().await;
    insert_pair(&db, "USD", "EUR", Some(days_ago(3)), "frankfurter").await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![
            rate(days_ago(10), "USD", "EUR", dec!(1.0)),
            rate(days_ago(9), "USD", "EUR", dec!(1.1)),
            rate(today(), "USD", "EUR", dec!(1.5)),
        ]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(30), today(), true).await;

    assert_eq!(
        pair(&db, "USD", "EUR").await.first_provider_rate_on,
        Some(days_ago(10))
    );
}

/// Sure: test/models/exchange_rate/importer_test.rb: "first_provider_rate_on is reset when Frankfurter replaces a keyless Twelve Data"
///
/// The setting and environment stubs of Sure's test are replaced by the provider name the import
/// is given: the pair was recorded by another provider, so its first date is forgotten.
#[tokio::test]
async fn first_provider_rate_on_is_reset_when_frankfurter_replaces_a_keyless_twelve_data() {
    let db = test_db().await;
    insert_pair(&db, "USD", "EUR", Some(days_ago(10)), "twelve_data").await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![
            rate(days_ago(3), "USD", "EUR", dec!(1.3)),
            rate(today(), "USD", "EUR", dec!(1.5)),
        ]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(30), today(), true).await;

    let row = pair(&db, "USD", "EUR").await;
    assert_eq!(row.provider_name.as_deref(), Some("frankfurter"));
    assert_eq!(row.first_provider_rate_on, Some(days_ago(3)));
}

/// Sure: test/models/exchange_rate/importer_test.rb: "first_provider_rate_on is NOT moved forward when provider shrinks coverage"
#[tokio::test]
async fn first_provider_rate_on_is_not_moved_forward_when_provider_shrinks_coverage() {
    let db = test_db().await;
    insert_pair(&db, "USD", "EUR", Some(days_ago(10)), "frankfurter").await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![
            rate(days_ago(3), "USD", "EUR", dec!(1.3)),
            rate(today(), "USD", "EUR", dec!(1.5)),
        ]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(30), today(), true).await;

    assert_eq!(
        pair(&db, "USD", "EUR").await.first_provider_rate_on,
        Some(days_ago(10))
    );
}

/// Sure: test/models/exchange_rate/importer_test.rb: "incremental sync on pre-coverage pair skips pre-coverage window"
#[tokio::test]
async fn incremental_sync_on_pre_coverage_pair_skips_pre_coverage_window() {
    let db = test_db().await;
    let clamp_date = days_ago(5);
    insert_pair(&db, "USD", "EUR", Some(clamp_date), "frankfurter").await;
    for (idx, date) in dates(clamp_date, days_ago(1)).into_iter().enumerate() {
        insert_rate(
            &db,
            "USD",
            "EUR",
            date,
            dec!(1.0) + Decimal::from(idx) * dec!(0.01),
        )
        .await;
    }
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "EUR",
        ok(vec![rate(today(), "USD", "EUR", dec!(1.5))]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(30), today(), false).await;

    assert_eq!(fake.calls_for("USD", "EUR")[0].start, fetch_start(today()));
    assert_eq!(
        stored(&db, "USD", "EUR").await.last().map(|(_, r)| *r),
        Some(dec!(1.5))
    );
}

/// Sure: test/models/exchange_rate/importer_test.rb: "skips provider call when all rates exist in clamped range"
#[tokio::test]
async fn skips_provider_call_when_all_rates_exist_in_clamped_range() {
    let db = test_db().await;
    let clamp_date = days_ago(3);
    insert_pair(&db, "USD", "EUR", Some(clamp_date), "frankfurter").await;
    for (idx, date) in dates(clamp_date, today()).into_iter().enumerate() {
        insert_rate(
            &db,
            "USD",
            "EUR",
            date,
            dec!(1.0) + Decimal::from(idx) * dec!(0.01),
        )
        .await;
    }
    let fake = FakeRates::new("frankfurter");

    import(&db, &fake, "USD", "EUR", days_ago(30), today(), false).await;

    assert!(fake.calls().is_empty());
}

/// Sure: test/models/exchange_rate/importer_test.rb: "clamps provider fetch to max_history_days when provider exposes limit"
#[tokio::test]
async fn clamps_provider_fetch_to_max_history_days_when_provider_exposes_limit() {
    let db = test_db().await;
    let fake = FakeRates::with_max_history("frankfurter", 10);
    fake.answer(
        "USD",
        "EUR",
        ok(vec![rate(today(), "USD", "EUR", dec!(1.5))]),
    );

    import(&db, &fake, "USD", "EUR", days_ago(60), today(), false).await;

    assert_eq!(
        fake.calls_for("USD", "EUR")[0].start,
        today() - TimeDelta::days(10)
    );
}

/// Not a Sure test: the top-level import takes the per-pair lock and skips while it is held.
#[tokio::test]
async fn import_provider_rates_skips_a_pair_whose_import_is_already_running() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "SEK",
        ok(vec![rate(today(), "USD", "SEK", dec!(10.5))]),
    );
    let providers = Providers {
        exchange_rates: Some(fake.clone()),
        configured_exchange_rate_provider: "frankfurter".into(),
        ..Providers::default()
    };
    let lock_key = format!("exchange_rate_import:USD:SEK:{}", today());
    assert!(cache::write_unless_exist(
        &lock_key,
        json!("other worker"),
        std::time::Duration::from_secs(300)
    ));

    let count = import_provider_rates(&db, &providers, "USD", "SEK", today(), today(), false)
        .await
        .unwrap();

    assert_eq!(count, 0);
    assert!(fake.calls().is_empty());
    assert_eq!(
        cache::read(&lock_key),
        Some(json!("other worker")),
        "the other worker's lock is left alone"
    );
}

/// Not a Sure test: the top-level import releases its own lock once the import has finished.
#[tokio::test]
async fn import_provider_rates_releases_its_lock_after_the_import() {
    let db = test_db().await;
    let fake = FakeRates::new("frankfurter");
    fake.answer(
        "USD",
        "NOK",
        ok(vec![rate(today(), "USD", "NOK", dec!(10.5))]),
    );
    let providers = Providers {
        exchange_rates: Some(fake.clone()),
        configured_exchange_rate_provider: "frankfurter".into(),
        ..Providers::default()
    };

    let count = import_provider_rates(&db, &providers, "USD", "NOK", today(), today(), false)
        .await
        .unwrap();

    assert_eq!(count, 2, "the forward rate and its inverse are written");
    assert!(cache::read(&format!("exchange_rate_import:USD:NOK:{}", today())).is_none());
}
