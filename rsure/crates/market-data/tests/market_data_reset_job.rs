//! `MarketDataResetJob`, ported from `test/jobs/market_data_reset_job_test.rb`.
//!
//! The reset runs against fake providers with the windows and pairs computed from real rows. The
//! Redis guard of Sure is the reset's own `jobs` row here, so the Redis-key tests are not ported.
//! Each test uses its own currency: the import lock is process-wide, so two tests sharing one
//! would skip each other's import when they run in parallel.

#[path = "market_data_support/mod.rs"]
mod support;

use chrono::Utc;
use kernel::db::Db;
use kernel::jobs::{Registry, run_next};
use kernel::test_support::{app_state, test_db};
use market_data::importer::today;
use market_data::jobs::{ResetEnqueue, enqueue_reset, perform_reset, register};
use rust_decimal_macros::dec;
use support::{FakeRates, FakeSecurities, days_ago, providers, rate};
use uuid::Uuid;

/// What the reset tests start from: a brokerage holding AAPL since a year ago, a foreign-currency
/// transaction in `currency` a year ago, prices and rates inside and before the requested window.
struct Scenario {
    account: Uuid,
    security: Uuid,
}

async fn scenario(db: &Db, currency: &str) -> Scenario {
    let family = support::family(db, Some("USD")).await;
    let account = support::account(db, family, "Brokerage", "USD", "Investment").await;
    let security = support::security(db, "AAPL", "XNAS", false).await;
    support::trade(
        db,
        account,
        security,
        days_ago(365),
        dec!(1),
        dec!(100),
        "USD",
    )
    .await;
    support::holding(db, account, security, today(), dec!(1), dec!(200), "USD").await;
    support::transaction(db, account, days_ago(365), dec!(10), currency).await;

    support::price(db, security, days_ago(20), dec!(200), "USD").await;
    support::price(db, security, days_ago(730), dec!(150), "USD").await;
    rate(db, currency, "USD", days_ago(20), dec!(0.9)).await;
    rate(db, currency, "USD", days_ago(730), dec!(0.8)).await;
    Scenario { account, security }
}

async fn price_exists(db: &Db, security: Uuid, date: chrono::NaiveDate) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM security_prices WHERE security_id = $1 AND date = $2)",
    )
    .bind(security)
    .bind(date)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn rate_exists(db: &Db, from: &str, date: chrono::NaiveDate) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM exchange_rates WHERE from_currency = $1 AND date = $2)",
    )
    .bind(from)
    .bind(date)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn sync_jobs(db: &Db) -> i64 {
    support::count(
        db,
        "SELECT count(*) FROM rsure_jobs WHERE name = 'sync_account'",
    )
    .await
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "deletes the data the import requests, re-imports it, then syncs every account"
#[tokio::test]
async fn deletes_the_data_the_import_requests_re_imports_it_then_syncs_every_account() {
    let db = test_db().await;
    let s = scenario(&db, "EUR").await;
    let providers = providers(Some(FakeRates::new()), vec![FakeSecurities::new(None)]);

    assert!(perform_reset(&db, &providers).await.unwrap());

    assert!(
        !price_exists(&db, s.security, days_ago(20)).await,
        "prices in the window are deleted"
    );
    assert!(
        !rate_exists(&db, "EUR", days_ago(20)).await,
        "rates in the window are deleted"
    );
    assert!(
        price_exists(&db, s.security, days_ago(730)).await,
        "prices before the window stay"
    );
    assert!(
        rate_exists(&db, "EUR", days_ago(730)).await,
        "rates before the window stay"
    );
    assert_eq!(sync_jobs(&db).await, 1, "every account is synced");
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "imports with the cache cleared so stored coverage does not shorten the request"
#[tokio::test]
async fn imports_with_the_cache_cleared_so_stored_coverage_does_not_shorten_the_request() {
    let db = test_db().await;
    scenario(&db, "NOK").await;
    let fake = FakeRates::new();
    let providers = providers(Some(fake.clone()), vec![]);

    assert!(perform_reset(&db, &providers).await.unwrap());

    let calls = fake.calls_for("NOK", "USD");
    assert_eq!(calls.len(), 1);
    // The pair's window starts a year ago: the request starts five days before it, not at the
    // stored coverage.
    assert_eq!(calls[0].start, days_ago(365) - chrono::Duration::days(5));
    assert_eq!(calls[0].end, today());
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "keeps prices and rates older than the provider's history"
#[tokio::test]
async fn keeps_prices_and_rates_older_than_the_providers_history() {
    let db = test_db().await;
    let s = scenario(&db, "DKK").await;
    rate(&db, "DKK", "USD", today(), dec!(0.95)).await;
    let providers = providers(
        Some(FakeRates::with_max_history(Some(0))),
        vec![FakeSecurities::new(Some(10))],
    );

    perform_reset(&db, &providers).await.unwrap();

    assert!(
        price_exists(&db, s.security, days_ago(20)).await,
        "20 days back is beyond a 10-day history"
    );
    assert!(rate_exists(&db, "DKK", days_ago(730)).await);
    assert!(
        !rate_exists(&db, "DKK", today()).await,
        "today's rate is within a latest-only history"
    );
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "keeps data that no configured provider can fetch again"
#[tokio::test]
async fn keeps_data_that_no_configured_provider_can_fetch_again() {
    let db = test_db().await;
    let s = scenario(&db, "SEK").await;
    let providers = providers(None, vec![]);

    perform_reset(&db, &providers).await.unwrap();

    assert!(rate_exists(&db, "SEK", days_ago(20)).await);
    assert!(price_exists(&db, s.security, days_ago(20)).await);
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "keeps offline securities, balances and holdings"
#[tokio::test]
async fn keeps_offline_securities_balances_and_holdings() {
    let db = test_db().await;
    let s = scenario(&db, "CZK").await;
    let offline = support::security(&db, "OFFL", "XNAS", true).await;
    support::holding(
        &db,
        s.account,
        offline,
        days_ago(20),
        dec!(1),
        dec!(10),
        "USD",
    )
    .await;
    support::price(&db, offline, days_ago(20), dec!(10), "USD").await;
    sqlx::query(
        "INSERT INTO balances (account_id, date, balance, currency, created_at, updated_at) \
         VALUES ($1, $2, 1000, 'USD', now(), now())",
    )
    .bind(s.account)
    .bind(today())
    .execute(&*db)
    .await
    .unwrap();
    let providers = providers(Some(FakeRates::new()), vec![FakeSecurities::new(None)]);

    perform_reset(&db, &providers).await.unwrap();

    assert!(
        price_exists(&db, offline, days_ago(20)).await,
        "an offline security keeps its prices"
    );
    assert_eq!(
        support::count(&db, "SELECT count(*) FROM balances").await,
        1
    );
    assert_eq!(
        support::count(&db, "SELECT count(*) FROM holdings").await,
        2
    );
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "still imports exchange rates and syncs every account when the price import fails"
///
/// The exchange-rate import fails here, through a trigger on the rate insert. The price step is
/// failed the same way in the test below.
#[tokio::test]
async fn still_syncs_every_account_when_an_import_fails() {
    let db = test_db().await;
    scenario(&db, "ISK").await;
    sqlx::query(
        "CREATE OR REPLACE FUNCTION rsure_test_fail_isk() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'provider down'; END $$",
    )
    .execute(&*db)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER rsure_test_fail_isk BEFORE INSERT ON exchange_rates \
         FOR EACH ROW WHEN (NEW.from_currency = 'ISK') EXECUTE FUNCTION rsure_test_fail_isk()",
    )
    .execute(&*db)
    .await
    .unwrap();
    let fake = FakeRates::new();
    fake.answer("ISK", "USD", vec![(days_ago(20), dec!(0.007))]);
    let providers = providers(Some(fake), vec![]);

    let before = support::count(
        &db,
        "SELECT count(*) FROM debug_log_entries WHERE source = 'MarketDataResetJob'",
    )
    .await;
    perform_reset(&db, &providers).await.unwrap();

    assert_eq!(
        support::count(
            &db,
            "SELECT count(*) FROM debug_log_entries WHERE source = 'MarketDataResetJob'"
        )
        .await,
        before + 1
    );
    assert_eq!(sync_jobs(&db).await, 1);
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "still imports exchange rates and syncs every account when the price import fails"
///
/// The price import fails on its first stored price, through a trigger on the price insert for the
/// scenario's security. The exchange rates still import and the account is still synced.
#[tokio::test]
async fn still_imports_exchange_rates_and_syncs_every_account_when_the_price_import_fails() {
    let db = test_db().await;
    let scenario = scenario(&db, "THB").await;
    sqlx::query(
        "CREATE FUNCTION rsure_test_fail_prices() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'provider down'; END $$",
    )
    .execute(&*db)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TRIGGER rsure_test_fail_prices BEFORE INSERT ON security_prices \
         FOR EACH ROW WHEN (NEW.security_id = '{}') EXECUTE FUNCTION rsure_test_fail_prices()",
        scenario.security
    )))
    .execute(&*db)
    .await
    .unwrap();

    let rates = FakeRates::new();
    rates.answer("THB", "USD", vec![(days_ago(20), dec!(0.007))]);
    let securities = FakeSecurities::new(None);
    securities.answer_prices(
        "AAPL",
        &[(days_ago(20), dec!(200)), (days_ago(730), dec!(150))],
    );
    securities.answer_name("AAPL", "Apple");
    let providers = providers(Some(rates.clone()), vec![securities]);

    let before = support::count(
        &db,
        "SELECT count(*) FROM debug_log_entries WHERE source = 'MarketDataResetJob' AND level = 'error'",
    )
    .await;
    perform_reset(&db, &providers).await.unwrap();

    assert_eq!(
        support::count(
            &db,
            "SELECT count(*) FROM debug_log_entries WHERE source = 'MarketDataResetJob' AND level = 'error'",
        )
        .await,
        before + 1
    );
    assert!(
        !rates.calls_for("THB", "USD").is_empty(),
        "the rates still import"
    );
    assert_eq!(sync_jobs(&db).await, 1);
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "enqueue_once queues one reset until it has run"
#[tokio::test]
async fn enqueue_once_queues_one_reset_until_it_has_run() {
    let db = test_db().await;
    let mut registry = Registry::default();
    register(&mut registry);

    assert_eq!(enqueue_reset(&db).await.unwrap(), ResetEnqueue::Queued);
    assert_eq!(
        enqueue_reset(&db).await.unwrap(),
        ResetEnqueue::AlreadyQueued
    );

    assert!(
        run_next(&app_state(&db), &registry, Utc::now().naive_utc())
            .await
            .unwrap()
    );
    assert_eq!(enqueue_reset(&db).await.unwrap(), ResetEnqueue::Queued);
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "a run that finds another reset running keeps the guard"
///
/// The running reset is another session holding the advisory lock. The guard here is the queued row,
/// which is finished by the skipped run; the data stays as it was.
#[tokio::test]
async fn a_run_that_finds_another_reset_running_leaves_the_data_alone() {
    let db = test_db().await;
    let s = scenario(&db, "PLN").await;
    let providers = providers(Some(FakeRates::new()), vec![FakeSecurities::new(None)]);

    let mut other = db.acquire().await.unwrap();
    let held: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(1549865777575302297)")
        .fetch_one(&mut *other)
        .await
        .unwrap();
    assert!(held);

    assert!(
        !perform_reset(&db, &providers).await.unwrap(),
        "the reset is skipped"
    );
    assert!(price_exists(&db, s.security, days_ago(20)).await);
    assert!(rate_exists(&db, "PLN", days_ago(20)).await);

    sqlx::query("SELECT pg_advisory_unlock(1549865777575302297)")
        .execute(&mut *other)
        .await
        .unwrap();
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "the guard is released after the advisory lock"
///
/// Adapted: the advisory lock is released when the reset returns, so no lock of this database's
/// sessions is left behind.
#[tokio::test]
async fn the_advisory_lock_is_released_after_the_reset() {
    let db = test_db().await;
    scenario(&db, "HUF").await;
    let providers = providers(Some(FakeRates::new()), vec![FakeSecurities::new(None)]);

    perform_reset(&db, &providers).await.unwrap();

    let held = support::count(
        &db,
        "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
         WHERE l.locktype = 'advisory' AND a.datname = current_database()",
    )
    .await;
    assert_eq!(held, 0);
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "a run that cannot check the advisory lock releases the guard"
///
/// Adapted: a failing reset is finished, which releases the queued row that guards the next reset.
#[tokio::test]
async fn a_failed_reset_releases_the_guard() {
    let db = test_db().await;
    scenario(&db, "RON").await;
    let mut registry = Registry::default();
    register(&mut registry);
    sqlx::query(
        "CREATE OR REPLACE FUNCTION rsure_test_fail_delete() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'cannot delete'; END $$",
    )
    .execute(&*db)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER rsure_test_fail_delete BEFORE DELETE ON exchange_rates \
         FOR EACH ROW EXECUTE FUNCTION rsure_test_fail_delete()",
    )
    .execute(&*db)
    .await
    .unwrap();

    assert_eq!(enqueue_reset(&db).await.unwrap(), ResetEnqueue::Queued);
    assert!(
        run_next(&app_state(&db), &registry, Utc::now().naive_utc())
            .await
            .unwrap()
    );

    assert_eq!(enqueue_reset(&db).await.unwrap(), ResetEnqueue::Queued);
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "a deadlock in the deletes is retried and keeps the guard for the retry"
#[tokio::test]
async fn a_deadlock_in_the_deletes_is_retried_and_keeps_the_guard_for_the_retry() {
    let db = test_db().await;
    scenario(&db, "BGN").await;
    let mut registry = Registry::default();
    register(&mut registry);
    sqlx::query(
        "CREATE OR REPLACE FUNCTION rsure_test_deadlock() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'deadlock detected' USING ERRCODE = '40P01'; END $$",
    )
    .execute(&*db)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER rsure_test_deadlock BEFORE DELETE ON exchange_rates \
         FOR EACH ROW EXECUTE FUNCTION rsure_test_deadlock()",
    )
    .execute(&*db)
    .await
    .unwrap();

    assert_eq!(enqueue_reset(&db).await.unwrap(), ResetEnqueue::Queued);
    assert!(
        run_next(&app_state(&db), &registry, Utc::now().naive_utc())
            .await
            .unwrap()
    );

    let state: String =
        sqlx::query_scalar("SELECT state FROM rsure_jobs WHERE name = 'market_data_reset'")
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(state, "pending", "the reset is retried");
    assert_eq!(
        enqueue_reset(&db).await.unwrap(),
        ResetEnqueue::AlreadyQueued
    );
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "a run stopped by a Sidekiq shutdown keeps the guard for the requeued job"
#[tokio::test]
#[ignore = "Sidekiq shutdown has no equivalent: the job table requeues a running job after a crash, covered by the deadlock retry test"]
async fn a_run_stopped_by_a_sidekiq_shutdown_keeps_the_guard() {}

/// Sure: test/jobs/market_data_reset_job_test.rb: "enqueue_once reports a failure instead of raising when the job or the guard cannot be written"
#[tokio::test]
async fn enqueue_once_reports_a_failure_instead_of_raising_when_the_job_cannot_be_written() {
    let db = test_db().await;
    db.close().await;
    assert_eq!(enqueue_reset(&db).await.unwrap(), ResetEnqueue::Failed);
}

/// Sure: test/jobs/market_data_reset_job_test.rb: "a run does not release the guard of a reset queued after its own guard expired"
#[tokio::test]
#[ignore = "the guard is a row, not a Redis key with a TTL, so it cannot expire under a running reset"]
async fn a_run_does_not_release_the_guard_of_a_reset_queued_after_its_own_guard_expired() {}

/// Sure: test/jobs/market_data_reset_job_test.rb: "a run without a token, queued before guards had one, still releases the guard"
#[tokio::test]
#[ignore = "no tokenless guard key exists: the guard is a row"]
async fn a_run_without_a_token_still_releases_the_guard() {}
