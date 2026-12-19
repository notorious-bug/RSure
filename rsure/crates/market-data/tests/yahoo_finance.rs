//! `Provider::YahooFinance`: exchange rates, security prices, caching, errors, pacing, retries,
//! the cookie and crumb, and the symbol and exchange tables. Ported from
//! `test/models/provider/yahoo_finance_test.rb`.
//!
//! Sure stubs Yahoo with Mocha; these tests answer the same requests from [`MockServer`]. Pacing
//! and the result cache are process-wide, so each test gets its own cache prefix and pacing is off
//! unless a test turns it on.

mod common;

use std::net::TcpListener;
use std::time::{Duration, Instant};

use chrono::{NaiveDate, NaiveTime, TimeZone, Utc};
use common::{Canned, MockServer};
use kernel::db::Db;
use kernel::period::today_in;
use kernel::test_support;
use market_data::cache;
use market_data::provider::{ErrorKind, ExchangeRateProvider, Price, SecurityProvider};
use market_data::providers::yahoo_finance::YahooFinance;
use market_data::providers::yahoo_finance::chart;
use market_data::providers::yahoo_finance::client::{self, claim_slot};
use market_data::providers::yahoo_finance::symbols::{self, normalize_currency_and_price};
use reqwest::header::{HeaderMap, HeaderValue, SET_COOKIE};
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use uuid::Uuid;

const CHART: &str = "/v8/finance/chart/";

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("a valid date")
}

/// The Unix time of a UTC instant.
fn utc(year: i32, month: u32, day: u32, hour: u32) -> i64 {
    Utc.with_ymd_and_hms(year, month, day, hour, 0, 0)
        .unwrap()
        .timestamp()
}

/// A provider on the mock server with its own cache prefix.
fn provider(server: &MockServer) -> YahooFinance {
    YahooFinance::with_base_url(&server.base_url)
        .with_cache_prefix(format!("yf_{}", Uuid::new_v4()))
}

/// A URL nothing listens on, so a request fails to connect.
fn closed_port_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let addr = listener.local_addr().expect("a local address");
    drop(listener);
    format!("http://{addr}")
}

/// A one-bar chart of an FX pair, as Yahoo returns it for `date`.
fn fx_chart(date: NaiveDate, currency: Option<&str>, close: f64) -> Value {
    json!({ "chart": { "result": [ {
        "meta": { "currency": currency },
        "timestamp": [ date.and_time(NaiveTime::MIN).and_utc().timestamp() ],
        "indicators": { "quote": [ { "close": [ close ] } ] }
    } ] } })
}

/// A chart that Yahoo answers with an error body.
fn chart_error() -> Value {
    json!({ "chart": { "error": { "code": "Not Found" } } })
}

/// The cookie and crumb endpoints, answering with a fixed cookie and crumb.
fn answer_cookie_and_crumb(server: &MockServer, crumb: &str) {
    server.on(
        "/cookie",
        Canned::text(200, "").header("set-cookie", "A3=test-cookie; Max-Age=3600"),
    );
    server.on("/v1/test/getcrumb", Canned::text(200, crumb));
}

/// The debug log metadata of the entries in a category, oldest first.
async fn debug_log_metadata(db: &Db, category: &str) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT metadata FROM debug_log_entries WHERE category = $1 ORDER BY created_at",
    )
    .bind(category)
    .fetch_all(db)
    .await
    .expect("debug log readable")
}

// ================================
//      Exchange Rate Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_exchange_rates rejects a quote Yahoo gives no currency for"
#[tokio::test]
async fn fetch_exchange_rates_rejects_a_quote_yahoo_gives_no_currency_for() {
    let db = test_support::test_db().await;
    let pool: Db = (*db).clone();
    let server = MockServer::start().await;
    let day = date(2026, 10, 22);
    // Live on that date: GEL per 100 RUB, with no currency.
    server.on(&format!("{CHART}GELRUB=X"), Canned::json(chart_error()));
    server.on(
        &format!("{CHART}RUBGEL=X"),
        Canned::json(fx_chart(day, None, 3.1481)),
    );
    let provider = provider(&server).with_db(pool.clone());

    let result = provider.fetch_exchange_rates("GEL", "RUB", day, day).await;

    assert!(result.is_err());
    assert_eq!(
        vec![json!({ "symbol": "RUBGEL=X", "expected_currency": "GEL", "quote_currency": null })],
        debug_log_metadata(&pool, "exchange_rates").await
    );
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_exchange_rates takes a quote in the pair's currency as is and inverts the reverse quote"
#[tokio::test]
async fn fetch_exchange_rates_takes_a_quote_in_the_pairs_currency_as_is_and_inverts_the_reverse_quote()
 {
    let server = MockServer::start().await;
    let day = date(2026, 10, 22);
    server.on(
        &format!("{CHART}EURUSD=X"),
        Canned::json(fx_chart(day, Some("USD"), 1.12)),
    );
    server.on(&format!("{CHART}USDEUR=X"), Canned::json(chart_error()));
    let provider = provider(&server);

    let eur_usd = provider
        .fetch_exchange_rates("EUR", "USD", day, day)
        .await
        .unwrap();
    let usd_eur = provider
        .fetch_exchange_rates("USD", "EUR", day, day)
        .await
        .unwrap();

    assert_eq!(dec!(1.12), eur_usd[0].rate);
    // 1 / 1.12, rounded to 12 places.
    assert_eq!(dec!(0.892857142857), usd_eur[0].rate);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_exchange_rates dates each bar on the exchange's calendar"
#[tokio::test]
async fn fetch_exchange_rates_dates_each_bar_on_the_exchanges_calendar() {
    let server = MockServer::start().await;
    server.on(
        &format!("{CHART}EURUSD=X"),
        Canned::json(json!({ "chart": { "result": [ {
            "meta": { "currency": "USD", "exchangeTimezoneName": "Europe/London" },
            "timestamp": [ utc(2026, 6, 23, 23), utc(2026, 6, 24, 23), utc(2026, 6, 25, 23) ],
            "indicators": { "quote": [ { "close": [ 1.11, 1.12, 1.13 ] } ] }
        } ] } })),
    );
    let provider = provider(&server);

    let rates = provider
        .fetch_exchange_rates("EUR", "USD", date(2026, 6, 24), date(2026, 6, 25))
        .await
        .unwrap();

    let dated: Vec<_> = rates.iter().map(|rate| (rate.date, rate.rate)).collect();
    assert_eq!(
        vec![
            (date(2026, 6, 24), dec!(1.11)),
            (date(2026, 6, 25), dec!(1.12))
        ],
        dated
    );
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_exchange_rates matches the quote currency regardless of case"
#[tokio::test]
async fn fetch_exchange_rates_matches_the_quote_currency_regardless_of_case() {
    let server = MockServer::start().await;
    let day = date(2026, 10, 22);
    // The symbol is sent as the caller wrote it.
    server.on(
        "/v8/finance/chart/eurusd=X",
        Canned::json(fx_chart(day, Some("USD"), 1.12)),
    );
    let provider = provider(&server);

    let rates = provider
        .fetch_exchange_rates("eur", "usd", day, day)
        .await
        .unwrap();

    assert_eq!(dec!(1.12), rates[0].rate);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_exchange_rate returns 1.0 for same currency"
#[tokio::test]
async fn fetch_exchange_rate_returns_1_0_for_same_currency() {
    let server = MockServer::start().await;
    let day = date(2024, 1, 15);

    let rate = provider(&server)
        .fetch_exchange_rate("USD", "USD", day)
        .await
        .unwrap();

    assert_eq!(dec!(1.0), rate.rate);
    assert_eq!("USD", rate.from);
    assert_eq!("USD", rate.to);
    assert_eq!(day, rate.date);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_exchange_rate keeps a rate limit or authentication failure as its own error"
#[tokio::test]
async fn fetch_exchange_rate_keeps_a_rate_limit_or_authentication_failure_as_its_own_error() {
    let day = date(2026, 10, 22);

    let limited = MockServer::start().await;
    limited.on(&format!("{CHART}KZTRUB=X"), Canned::status(429));
    let error = provider(&limited)
        .fetch_exchange_rate("KZT", "RUB", day)
        .await
        .unwrap_err();
    assert_eq!(ErrorKind::RateLimit, error.kind);

    // The chart refuses the request and there is no cookie to retry with.
    let refused = MockServer::start().await;
    refused.on(&format!("{CHART}KZTRUB=X"), Canned::status(401));
    let error = provider(&refused)
        .fetch_exchange_rate("KZT", "RUB", day)
        .await
        .unwrap_err();
    assert_eq!(ErrorKind::Authentication, error.kind);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_exchange_rate still wraps any other failure in a plain error"
#[tokio::test]
async fn fetch_exchange_rate_still_wraps_any_other_failure_in_a_plain_error() {
    // No chart for the pair: the answer is a 404 for both symbols.
    let server = MockServer::start().await;

    let error = provider(&server)
        .fetch_exchange_rate("KZT", "RUB", date(2026, 10, 22))
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::NotFound, error.kind);
    assert_eq!(
        "Failed to fetch exchange rates: No chart data found for currency pair KZT/RUB",
        error.message
    );
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_exchange_rate handles invalid currency codes"
#[tokio::test]
async fn fetch_exchange_rate_handles_invalid_currency_codes() {
    let server = MockServer::start().await;
    let day = date(2024, 1, 15);
    let provider = provider(&server);

    assert!(
        provider
            .fetch_exchange_rate("INVALID", "USD", day)
            .await
            .is_err()
    );
    assert!(
        provider
            .fetch_exchange_rate("USD", "INVALID", day)
            .await
            .is_err()
    );
    assert!(provider.fetch_exchange_rate("", "USD", day).await.is_err());
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_exchange_rates returns same currency rates"
#[tokio::test]
async fn fetch_exchange_rates_returns_same_currency_rates() {
    let server = MockServer::start().await;
    let start = date(2024, 1, 10);
    let end = date(2024, 1, 12);

    let rates = provider(&server)
        .fetch_exchange_rates("USD", "USD", start, end)
        .await
        .unwrap();

    let expected: Vec<NaiveDate> = vec![date(2024, 1, 10), date(2024, 1, 11), date(2024, 1, 12)];
    assert_eq!(
        expected,
        rates.iter().map(|rate| rate.date).collect::<Vec<_>>()
    );
    assert!(rates.iter().all(|rate| rate.rate == dec!(1.0)));
    assert!(
        rates
            .iter()
            .all(|rate| rate.from == "USD" && rate.to == "USD")
    );
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_exchange_rates validates date range"
#[tokio::test]
async fn fetch_exchange_rates_validates_date_range() {
    let server = MockServer::start().await;
    let today = today_in("UTC");
    let provider = provider(&server);

    let reversed = provider
        .fetch_exchange_rates("USD", "EUR", today, today - chrono::Days::new(1))
        .await;
    assert_eq!(
        Some(ErrorKind::InvalidRequest),
        reversed.err().map(|e| e.kind)
    );

    let too_long = provider
        .fetch_exchange_rates(
            "USD",
            "EUR",
            today.checked_sub_months(chrono::Months::new(72)).unwrap(),
            today,
        )
        .await;
    assert_eq!(
        Some(ErrorKind::InvalidRequest),
        too_long.err().map(|e| e.kind)
    );
}

// ================================
//      Security Price Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_security_price handles invalid symbol"
#[tokio::test]
async fn fetch_security_price_handles_invalid_symbol() {
    let server = MockServer::start().await;

    let result = provider(&server)
        .fetch_security_price("", Some("XNAS"), date(2024, 1, 15))
        .await;

    assert!(result.is_err());
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_security_prices dates each bar on the exchange's calendar"
#[tokio::test]
async fn fetch_security_prices_dates_each_bar_on_the_exchanges_calendar() {
    let server = MockServer::start().await;
    server.on(
        &format!("{CHART}CBA.AX"),
        Canned::json(json!({ "chart": { "result": [ {
            "meta": { "currency": "AUD", "exchangeName": "ASX", "exchangeTimezoneName": "Australia/Sydney" },
            "timestamp": [ utc(2026, 11, 11, 23) ],
            "indicators": { "quote": [ { "close": [ 172.5 ] } ] }
        } ] } })),
    );

    let prices = provider(&server)
        .fetch_security_prices("CBA.AX", None, date(2026, 11, 12), date(2026, 11, 12))
        .await
        .unwrap();

    assert_eq!(
        vec![date(2026, 11, 12)],
        prices.iter().map(|p| p.date).collect::<Vec<_>>()
    );
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_security_prices uses the Colombian Yahoo suffix once and COP fallback"
#[tokio::test]
async fn fetch_security_prices_uses_the_colombian_yahoo_suffix_once_and_cop_fallback() {
    let server = MockServer::start().await;
    let day = date(2024, 1, 15);
    server.on(
        &format!("{CHART}CIBEST.CL"),
        Canned::json(json!({ "chart": { "result": [ {
            "meta": { "exchangeName": "BVC" },
            "timestamp": [ utc(2024, 1, 15, 0) ],
            "indicators": { "quote": [ { "close": [ 42350.0 ] } ] }
        } ] } })),
    );
    let provider = provider(&server);

    for symbol in ["CIBEST", "CIBEST.CL"] {
        let prices = provider
            .fetch_security_prices(symbol, Some("XBOG"), day, day)
            .await
            .unwrap();
        let price = sole(prices);
        assert_eq!("CIBEST.CL", price.symbol);
        assert_eq!("COP", price.currency);
        assert_eq!(Some("XBOG"), price.exchange_operating_mic.as_deref());
    }
    assert_eq!(2, server.requests_to(&format!("{CHART}CIBEST.CL")).len());
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_security_prices asks Yahoo for the Toronto listing with CAD fallback"
#[tokio::test]
async fn fetch_security_prices_asks_yahoo_for_the_toronto_listing_with_cad_fallback() {
    let server = MockServer::start().await;
    let day = date(2024, 1, 15);
    server.on(
        &format!("{CHART}CSH-UN.TO"),
        Canned::json(json!({ "chart": { "result": [ {
            "meta": { "exchangeName": "TOR" },
            "timestamp": [ utc(2024, 1, 15, 0) ],
            "indicators": { "quote": [ { "close": [ 21.22 ] } ] }
        } ] } })),
    );
    let provider = provider(&server);

    for symbol in ["CSH.UN", "CSH-UN", "CSH-UN.TO"] {
        let prices = provider
            .fetch_security_prices(symbol, Some("XTSE"), day, day)
            .await
            .unwrap();
        let price = sole(prices);
        assert_eq!("CSH-UN.TO", price.symbol);
        assert_eq!("CAD", price.currency);
        assert_eq!(Some("XTSE"), price.exchange_operating_mic.as_deref());
    }
    assert_eq!(3, server.requests_to(&format!("{CHART}CSH-UN.TO")).len());
}

/// The one price of a result, as Sure's `response.data.sole`.
fn sole(prices: Vec<Price>) -> Price {
    let [price]: [Price; 1] = prices.try_into().expect("exactly one price");
    price
}

// ================================
//         Caching Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_authenticated_chart refreshes credentials after an Unauthorized body"
#[tokio::test]
async fn fetch_authenticated_chart_refreshes_credentials_after_an_unauthorized_body() {
    let server = MockServer::start().await;
    // Sent with the fresh crumb: answered first, so the anonymous request gets the error body.
    server.on(
        "/v8/finance/chart/AAPL",
        Canned::json(json!({ "chart": { "result": [ {} ] } })).when_query("crumb", "fresh-crumb"),
    );
    server.on(
        "/v8/finance/chart/AAPL",
        Canned::json(json!({ "chart": { "error": { "code": "Unauthorized" } } })),
    );
    answer_cookie_and_crumb(&server, "fresh-crumb");
    let provider = provider(&server);

    let result = provider
        .fetch_authenticated_chart("AAPL", &[])
        .await
        .unwrap();

    assert_eq!(json!([{}]), result["chart"]["result"]);
    let retried = server
        .requests_to("/v8/finance/chart/AAPL")
        .into_iter()
        .find(|request| request.query.contains_key("crumb"))
        .expect("retried with a crumb");
    assert_eq!("fresh-crumb", retried.query["crumb"]);
    assert_eq!("A3=test-cookie", retried.headers["cookie"]);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_authenticated_chart refreshes credentials after an HTTP 401"
#[tokio::test]
async fn fetch_authenticated_chart_refreshes_credentials_after_an_http_401() {
    let server = MockServer::start().await;
    server.on(
        "/v8/finance/chart/AAPL",
        Canned::json(json!({ "chart": { "result": [ {} ] } })).when_query("crumb", "fresh-crumb"),
    );
    server.on("/v8/finance/chart/AAPL", Canned::text(401, "Invalid Crumb"));
    answer_cookie_and_crumb(&server, "fresh-crumb");
    let provider = provider(&server);

    let result = provider
        .fetch_authenticated_chart("AAPL", &[])
        .await
        .unwrap();

    assert_eq!(json!([{}]), result["chart"]["result"]);
    let retried = server
        .requests_to("/v8/finance/chart/AAPL")
        .into_iter()
        .find(|request| request.query.contains_key("crumb"))
        .expect("retried with a crumb");
    assert_eq!("fresh-crumb", retried.query["crumb"]);
}

// ================================
//       Error Handling Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "handles Faraday errors gracefully"
#[tokio::test]
async fn handles_faraday_errors_gracefully() {
    let provider = YahooFinance::with_base_url(closed_port_url());

    let error = provider
        .fetch_security_prices("AAPL", Some("XNAS"), date(2024, 1, 15), date(2024, 1, 15))
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::Unreachable, error.kind);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "handles rate limit errors"
#[tokio::test]
async fn handles_rate_limit_errors() {
    let server = MockServer::start().await;
    server.on(
        &format!("{CHART}AAPL"),
        Canned::text(429, "Too many requests"),
    );

    let error = provider(&server)
        .fetch_security_prices("AAPL", Some("XNAS"), date(2024, 1, 15), date(2024, 1, 15))
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::RateLimit, error.kind);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "classifies a successful crumb response containing a rate limit body"
///
/// Sure runs this through `fetch_security_info`, which task G ports. The crumb classification is
/// in `request_cookie_and_crumb`, which this test calls directly.
#[tokio::test]
async fn classifies_a_successful_crumb_response_containing_a_rate_limit_body() {
    let server = MockServer::start().await;
    answer_cookie_and_crumb(&server, "Too Many Requests");

    let error = provider(&server)
        .request_cookie_and_crumb()
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::RateLimit, error.kind);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "handles 401 unauthorized as authentication error"
#[tokio::test]
async fn handles_401_unauthorized_as_authentication_error() {
    let server = MockServer::start().await;
    server.on(&format!("{CHART}AAPL"), Canned::text(401, "Invalid Crumb"));
    answer_cookie_and_crumb(&server, "crumb");

    let error = provider(&server)
        .fetch_security_prices("AAPL", Some("XNAS"), date(2024, 1, 15), date(2024, 1, 15))
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::Authentication, error.kind);
    assert!(error.message.contains("authentication failed"));
}

// ================================
//     User-Agent Rotation Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "random_user_agent returns value from USER_AGENTS pool"
#[test]
fn random_user_agent_returns_value_from_user_agents_pool() {
    assert!(client::USER_AGENTS.contains(&client::random_user_agent()));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "USER_AGENTS contains multiple modern browser user-agents"
#[test]
fn user_agents_contains_multiple_modern_browser_user_agents() {
    assert!(client::USER_AGENTS.len() >= 5);
    assert!(
        client::USER_AGENTS
            .iter()
            .all(|agent| agent.contains("Mozilla"))
    );
}

// ================================
//        Throttling Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "throttle_request enforces minimum interval between requests"
///
/// Adapted: Sure's per-instance throttle is part of the process-wide clock, so two requests from one
/// instance are at least one interval apart.
#[tokio::test]
async fn throttle_request_enforces_minimum_interval_between_requests() {
    let server = MockServer::start().await;
    server.on(&format!("{CHART}THROTTLE1.X"), Canned::json(chart_error()));
    let provider = provider(&server).with_min_request_interval(Duration::from_millis(200));

    let start = Instant::now();
    let _ = provider
        .fetch_security_prices("THROTTLE1.X", None, date(2024, 1, 15), date(2024, 1, 15))
        .await;
    let _ = provider
        .fetch_security_prices("THROTTLE1.X", None, date(2024, 1, 15), date(2024, 1, 15))
        .await;

    assert!(start.elapsed() >= Duration::from_millis(200));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "wait_for_request_slot shares the request budget across provider instances"
///
/// Adapted: the budget is process-wide, so the second instance waits for the first one's attempt.
#[tokio::test]
async fn wait_for_request_slot_shares_the_request_budget_across_instances() {
    let server = MockServer::start().await;
    server.on(&format!("{CHART}SHARED1.X"), Canned::json(chart_error()));
    let first = provider(&server).with_min_request_interval(Duration::from_millis(200));
    let second = provider(&server).with_min_request_interval(Duration::from_millis(200));

    let start = Instant::now();
    let _ = first
        .fetch_security_prices("SHARED1.X", None, date(2024, 1, 15), date(2024, 1, 15))
        .await;
    let _ = second
        .fetch_security_prices("SHARED1.X", None, date(2024, 1, 15), date(2024, 1, 15))
        .await;

    assert!(start.elapsed() >= Duration::from_millis(200));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "wait_for_request_slot queues behind a full horizon instead of bypassing the budget"
#[test]
fn wait_for_request_slot_queues_behind_a_full_horizon_instead_of_bypassing_the_budget() {
    let interval = Duration::from_millis(500);
    let max_wait = Duration::from_secs(1);
    let now = tokio::time::Instant::now();
    let mut last = None;

    assert_eq!(now, claim_slot(&mut last, now, interval, max_wait));
    assert_eq!(
        now + interval,
        claim_slot(&mut last, now, interval, max_wait)
    );
    assert_eq!(
        now + max_wait,
        claim_slot(&mut last, now, interval, max_wait)
    );
    // The next slot is past the horizon: wait the horizon and claim nothing.
    assert_eq!(
        now + max_wait,
        claim_slot(&mut last, now, interval, max_wait)
    );
    assert_eq!(Some(now + max_wait), last);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "every Yahoo client claims a request slot after its retry middleware"
///
/// Sure checks the Faraday middleware order. The Rust clients all pace through one function, so this
/// checks that the cookie, the crumb and the chart requests each wait their turn.
#[tokio::test]
async fn every_yahoo_client_claims_a_request_slot_after_its_retry_middleware() {
    let server = MockServer::start().await;
    answer_cookie_and_crumb(&server, "crumb");
    server.on(
        &format!("{CHART}PACED1.X"),
        Canned::json(json!({ "chart": { "result": [ {} ] } })),
    );
    let provider = provider(&server).with_min_request_interval(Duration::from_millis(200));

    let start = Instant::now();
    provider.request_cookie_and_crumb().await.unwrap();
    provider
        .client()
        .get_json(&server.url(&format!("{CHART}PACED1.X")), &[], None)
        .await
        .unwrap();

    // Three paced attempts: the cookie, the crumb and the chart. The third waits 400 ms.
    assert!(start.elapsed() >= Duration::from_millis(400));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "BeforeEachAttempt runs again for each retried attempt"
///
/// Adapted: each retry is a fresh attempt that waits for its own slot.
#[tokio::test]
async fn before_each_attempt_runs_again_for_each_retried_attempt() {
    let server = MockServer::start().await;
    server.on(&format!("{CHART}RETRY1.X"), Canned::status(429));
    let provider = provider(&server)
        .with_retries(2, Duration::ZERO)
        .with_min_request_interval(Duration::from_millis(100));

    let start = Instant::now();
    let error = provider
        .client()
        .get_json(&server.url(&format!("{CHART}RETRY1.X")), &[], None)
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::RateLimit, error.kind);
    assert_eq!(3, server.requests_to(&format!("{CHART}RETRY1.X")).len());
    // Three attempts, so two waits of one interval after the first.
    assert!(start.elapsed() >= Duration::from_millis(200));
}

// ================================
//     Configuration Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "max_retries returns default value"
#[test]
fn max_retries_returns_default_value() {
    assert_eq!(5, YahooFinance::new().max_retries());
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "retry_interval returns default value"
#[test]
fn retry_interval_returns_default_value() {
    assert_eq!(Duration::from_secs(1), YahooFinance::new().retry_interval());
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "min_request_interval returns default value"
#[test]
fn min_request_interval_returns_default_value() {
    assert_eq!(
        Duration::from_millis(500),
        YahooFinance::new().min_request_interval()
    );
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "client retries on 5xx statuses in addition to 429"
#[tokio::test]
async fn client_retries_on_5xx_statuses_in_addition_to_429() {
    assert_eq!([429, 500, 502, 503, 504], client::RETRY_STATUSES);

    let server = MockServer::start().await;
    server.on(&format!("{CHART}RETRY2.X"), Canned::status(502));
    let provider = provider(&server).with_retries(2, Duration::ZERO);

    let error = provider
        .client()
        .get_json(&server.url(&format!("{CHART}RETRY2.X")), &[], None)
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::Http(502), error.kind);
    assert_eq!(3, server.requests_to(&format!("{CHART}RETRY2.X")).len());
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "authenticated_client retries on 5xx statuses in addition to 429"
#[tokio::test]
async fn authenticated_client_retries_on_5xx_statuses_in_addition_to_429() {
    let server = MockServer::start().await;
    server.on(&format!("{CHART}RETRY3.X"), Canned::status(503));
    let provider = provider(&server).with_retries(1, Duration::ZERO);

    let error = provider
        .client()
        .get_json(
            &server.url(&format!("{CHART}RETRY3.X")),
            &[],
            Some("A3=cookie"),
        )
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::Http(503), error.kind);
    assert_eq!(2, server.requests_to(&format!("{CHART}RETRY3.X")).len());
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_chart_data logs (rather than silently swallows) a Faraday error"
///
/// Sure's `Rails.logger.warn` is a `tracing` warning here; only the debug log entry is asserted.
#[tokio::test]
async fn fetch_chart_data_logs_rather_than_silently_swallows_a_faraday_error() {
    let db = test_support::test_db().await;
    let pool: Db = (*db).clone();
    let provider = YahooFinance::with_base_url(closed_port_url()).with_db(pool.clone());
    let today = today_in("UTC");

    let result = provider
        .fetch_chart_data("EURUSD=X", today - chrono::Days::new(5), today, "USD")
        .await
        .unwrap();

    assert_eq!(None, result);
    let logs: Vec<Value> = sqlx::query_scalar(
        "SELECT metadata FROM debug_log_entries WHERE category = 'provider_chart_fetch'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(1, logs.len());
    assert_eq!("EURUSD=X", logs[0]["symbol"]);
    assert_eq!("Faraday::ConnectionFailed", logs[0]["exception_class"]);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "fetch_exchange_rates reports a chart HTTP 429 as a rate limit, without trying the inverse symbol"
#[tokio::test]
async fn fetch_exchange_rates_reports_a_chart_http_429_as_a_rate_limit_without_trying_the_inverse_symbol()
 {
    let db = test_support::test_db().await;
    let pool: Db = (*db).clone();
    let server = MockServer::start().await;
    server.on(&format!("{CHART}KZTUSD=X"), Canned::text(429, "slow down"));
    let provider = provider(&server).with_db(pool.clone());

    let error = provider
        .fetch_exchange_rates("KZT", "USD", date(2026, 10, 20), date(2026, 10, 22))
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::RateLimit, error.kind);
    assert!(server.requests_to(&format!("{CHART}USDKZT=X")).is_empty());
    let logs = debug_log_metadata(&pool, "provider_chart_fetch").await;
    assert_eq!(1, logs.len());
    assert_eq!("Faraday::TooManyRequestsError", logs[0]["exception_class"]);
}

// ================================
//   Cookie/Crumb Authentication Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "extract_cookie extracts cookie from set-cookie header"
#[test]
fn extract_cookie_extracts_cookie_from_set_cookie_header() {
    let headers = headers_with_set_cookie(
        "B=abc123&b=3&s=qf; expires=Fri, 18-May-2028 00:00:00 GMT; path=/; domain=.yahoo.com",
    );

    assert_eq!(
        Some("B=abc123&b=3&s=qf".to_string()),
        client::extract_cookie(&headers)
    );
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "extract_cookie returns nil when no cookie header"
#[test]
fn extract_cookie_returns_nil_when_no_cookie_header() {
    assert_eq!(None, client::extract_cookie(&HeaderMap::new()));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "extract_cookie_max_age parses Max-Age from cookie header"
#[test]
fn extract_cookie_max_age_parses_max_age_from_cookie_header() {
    let headers = headers_with_set_cookie("A3=d=xxx; Max-Age=31557600; Domain=.yahoo.com");

    assert_eq!(
        Some(Duration::from_secs(31_557_600)),
        client::extract_cookie_max_age(&headers)
    );
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "extract_cookie_max_age returns nil when no Max-Age"
#[test]
fn extract_cookie_max_age_returns_nil_when_no_max_age() {
    let headers = headers_with_set_cookie("A3=d=xxx; Domain=.yahoo.com");

    assert_eq!(None, client::extract_cookie_max_age(&headers));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "clear_crumb_cache removes cached crumb"
#[test]
fn clear_crumb_cache_removes_cached_crumb() {
    let prefix = format!("yf_{}", Uuid::new_v4());
    let provider =
        YahooFinance::with_base_url("http://unused.invalid").with_cache_prefix(prefix.clone());
    let key = format!("{prefix}_auth_crumb");
    cache::write(&key, json!(["cookie", "crumb"]), Duration::from_secs(60));

    provider.clear_crumb_cache();

    assert_eq!(None, cache::read(&key));
}

fn headers_with_set_cookie(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        SET_COOKIE,
        HeaderValue::from_str(value).expect("a header value"),
    );
    headers
}

// ================================
//       Helper Method Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "map_country_code returns correct codes for exchanges"
#[test]
fn map_country_code_returns_correct_codes_for_exchanges() {
    assert_eq!(Some("US"), symbols::map_country_code("NASDAQ"));
    assert_eq!(Some("US"), symbols::map_country_code("NYSE"));
    assert_eq!(Some("GB"), symbols::map_country_code("LSE"));
    assert_eq!(Some("JP"), symbols::map_country_code("TOKYO"));
    assert_eq!(Some("CA"), symbols::map_country_code("TSX"));
    assert_eq!(Some("DE"), symbols::map_country_code("FRANKFURT"));
    assert_eq!(None, symbols::map_country_code("UNKNOWN"));
    assert_eq!(None, symbols::map_country_code(""));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "map_exchange_mic returns correct MIC codes"
#[test]
fn map_exchange_mic_returns_correct_mic_codes() {
    assert_eq!(Some("XNAS".to_string()), symbols::map_exchange_mic("NMS"));
    assert_eq!(Some("XNAS".to_string()), symbols::map_exchange_mic("NGM"));
    assert_eq!(Some("XNYS".to_string()), symbols::map_exchange_mic("NYQ"));
    assert_eq!(Some("XLON".to_string()), symbols::map_exchange_mic("LSE"));
    assert_eq!(Some("XTSE".to_string()), symbols::map_exchange_mic("TSE"));
    assert_eq!(
        Some("UNKNOWN".to_string()),
        symbols::map_exchange_mic("UNKNOWN")
    );
    assert_eq!(None, symbols::map_exchange_mic(""));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "map_exchange_mic returns XIDX for JKT"
#[test]
fn map_exchange_mic_returns_xidx_for_jkt() {
    assert_eq!(Some("XIDX".to_string()), symbols::map_exchange_mic("JKT"));
    assert_eq!(Some("XIDX".to_string()), symbols::map_exchange_mic("jkt"));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "validate_date_range! raises errors for invalid ranges"
#[test]
fn validate_date_range_raises_errors_for_invalid_ranges() {
    let today = today_in("UTC");
    let days_ago = |days: u64| today - chrono::Days::new(days);
    let years_ago = |years: u32| {
        today
            .checked_sub_months(chrono::Months::new(years * 12))
            .unwrap()
    };

    assert!(chart::validate_date_range(today, days_ago(1)).is_err());
    assert!(chart::validate_date_range(years_ago(6) - chrono::Days::new(1), today).is_err());

    assert!(chart::validate_date_range(years_ago(1), today).is_ok());
    assert!(chart::validate_date_range(years_ago(5), today).is_ok());
}

// ================================
//   Currency Normalization Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_currency_and_price converts GBp to GBP"
#[test]
fn normalize_currency_and_price_converts_gbp_to_gbp() {
    let (currency, price) = normalize_currency_and_price("GBp", dec!(1234.56));
    assert_eq!("GBP", currency);
    assert_eq!(dec!(12.3456), price);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_currency_and_price converts ZAc to ZAR"
#[test]
fn normalize_currency_and_price_converts_zac_to_zar() {
    let (currency, price) = normalize_currency_and_price("ZAc", dec!(5000.0));
    assert_eq!("ZAR", currency);
    assert_eq!(dec!(50.0), price);
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_currency_and_price leaves standard currencies unchanged"
#[test]
fn normalize_currency_and_price_leaves_standard_currencies_unchanged() {
    assert_eq!(
        ("USD".to_string(), dec!(100.50)),
        normalize_currency_and_price("USD", dec!(100.50))
    );
    assert_eq!(
        ("GBP".to_string(), dec!(50.25)),
        normalize_currency_and_price("GBP", dec!(50.25))
    );
    assert_eq!(
        ("EUR".to_string(), dec!(75.75)),
        normalize_currency_and_price("EUR", dec!(75.75))
    );
}

// ================================
//      Exchange Mapping Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "map_exchange_mic returns XNSE for NSE and NSI"
#[test]
fn map_exchange_mic_returns_xnse_for_nse_and_nsi() {
    assert_eq!(Some("XNSE".to_string()), symbols::map_exchange_mic("NSE"));
    assert_eq!(Some("XNSE".to_string()), symbols::map_exchange_mic("NSI"));
    assert_eq!(Some("XNSE".to_string()), symbols::map_exchange_mic("nse"));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "map_exchange_mic returns XBOM for BSE and BOM"
#[test]
fn map_exchange_mic_returns_xbom_for_bse_and_bom() {
    assert_eq!(Some("XBOM".to_string()), symbols::map_exchange_mic("BSE"));
    assert_eq!(Some("XBOM".to_string()), symbols::map_exchange_mic("BOM"));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "map_country_code returns IN for Indian exchanges"
#[test]
fn map_country_code_returns_in_for_indian_exchanges() {
    assert_eq!(Some("IN"), symbols::map_country_code("NSE"));
    assert_eq!(Some("IN"), symbols::map_country_code("BSE"));
    assert_eq!(Some("IN"), symbols::map_country_code("MUMBAI"));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "map_country_code returns ID for Indonesian exchanges"
#[test]
fn map_country_code_returns_id_for_indonesian_exchanges() {
    assert_eq!(Some("ID"), symbols::map_country_code("JAKARTA"));
    assert_eq!(Some("ID"), symbols::map_country_code("IDX"));
}

// ================================
//     normalize_symbol Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_symbol appends configured suffix for known MICs"
#[test]
fn normalize_symbol_appends_configured_suffix_for_known_mics() {
    assert_eq!(
        "RELIANCE.NS",
        symbols::normalize_symbol("RELIANCE", Some("XNSE"))
    );
    assert_eq!("INFY.NS", symbols::normalize_symbol("INFY", Some("XNSE")));
    assert_eq!(
        "500325.BO",
        symbols::normalize_symbol("500325", Some("XBOM"))
    );
    assert_eq!("BBCA.JK", symbols::normalize_symbol("BBCA", Some("XIDX")));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_symbol gives an ASX listing its .AX suffix once"
#[test]
fn normalize_symbol_gives_an_asx_listing_its_ax_suffix_once() {
    assert_eq!("BHP.AX", symbols::normalize_symbol("BHP", Some("XASX")));
    assert_eq!("BHP.AX", symbols::normalize_symbol("BHP.AX", Some("XASX")));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "venue_supported? accepts unsuffixed US venues and mapped ones, not unmapped ones"
#[test]
fn venue_supported_accepts_unsuffixed_us_venues_and_mapped_ones_not_unmapped_ones() {
    assert!(symbols::venue_supported(Some("XNAS"), ""));
    assert!(symbols::venue_supported(Some("XASX"), ""));
    assert!(symbols::venue_supported(None, ""));
    assert!(!symbols::venue_supported(Some("XHKG"), ""));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "venue_supported? accepts every US venue in the exchange list"
#[test]
fn venue_supported_accepts_every_us_venue_in_the_exchange_list() {
    assert!(symbols::US_MICS.contains(&"XNGS"));
    for mic in symbols::US_MICS {
        assert!(
            symbols::venue_supported(Some(mic), ""),
            "{mic} should be supported"
        );
    }
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "venue_supported? still refuses a non-US venue with no Yahoo suffix"
#[test]
fn venue_supported_still_refuses_a_non_us_venue_with_no_yahoo_suffix() {
    assert!(!symbols::venue_supported(Some("XHKG"), "0005"));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "venue_supported? accepts US over-the-counter venues"
#[test]
fn venue_supported_accepts_us_over_the_counter_venues() {
    for mic in ["OTCM", "OOTC", "PINX", "XOTC", "PNK"] {
        assert!(
            symbols::venue_supported(Some(mic), ""),
            "{mic} should be supported"
        );
    }
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "venue_supported? accepts a ticker that already carries a Yahoo suffix"
#[test]
fn venue_supported_accepts_a_ticker_that_already_carries_a_yahoo_suffix() {
    assert!(symbols::venue_supported(Some("XHKG"), "0005.HK"));
    assert!(symbols::venue_supported(Some("XJPX"), "7203.T"));
    assert!(!symbols::venue_supported(Some("XHKG"), "0005"));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "venue_supported? rejects a crypto ticker"
#[test]
fn venue_supported_rejects_a_crypto_ticker() {
    assert!(!symbols::venue_supported(None, "CRYPTO:BTC"));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_symbol does not double-suffix already suffixed symbols"
#[test]
fn normalize_symbol_does_not_double_suffix_already_suffixed_symbols() {
    assert_eq!(
        "RELIANCE.NS",
        symbols::normalize_symbol("RELIANCE.NS", Some("XNSE"))
    );
    assert_eq!(
        "500325.BO",
        symbols::normalize_symbol("500325.BO", Some("XBOM"))
    );
    assert_eq!(
        "BBCA.JK",
        symbols::normalize_symbol("BBCA.JK", Some("XIDX"))
    );
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_symbol leaves unconfigured MIC symbols unchanged"
#[test]
fn normalize_symbol_leaves_unconfigured_mic_symbols_unchanged() {
    assert_eq!("AAPL", symbols::normalize_symbol("AAPL", Some("XNAS")));
    assert_eq!("0005", symbols::normalize_symbol("0005", Some("XHKG")));
    assert_eq!("AAPL", symbols::normalize_symbol("AAPL", None));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_symbol appends the Yahoo suffix for European exchanges"
#[test]
fn normalize_symbol_appends_the_yahoo_suffix_for_european_exchanges() {
    assert_eq!("IUSQ.DE", symbols::normalize_symbol("IUSQ", Some("XETR")));
    assert_eq!("SAP.F", symbols::normalize_symbol("SAP", Some("XFRA")));
    assert_eq!("BARC.L", symbols::normalize_symbol("BARC", Some("XLON")));
    assert_eq!("MC.PA", symbols::normalize_symbol("MC", Some("XPAR")));
    assert_eq!("ASML.AS", symbols::normalize_symbol("ASML", Some("XAMS")));
    assert_eq!("NESN.SW", symbols::normalize_symbol("NESN", Some("XSWX")));
    assert_eq!(
        "VOLV-B.ST",
        symbols::normalize_symbol("VOLV-B", Some("XSTO"))
    );
    assert_eq!("OMV.VI", symbols::normalize_symbol("OMV", Some("XWBO")));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_symbol does not double-suffix a European symbol stored with its suffix"
#[test]
fn normalize_symbol_does_not_double_suffix_a_european_symbol_stored_with_its_suffix() {
    assert_eq!(
        "IUSQ.DE",
        symbols::normalize_symbol("IUSQ.DE", Some("XETR"))
    );
    assert_eq!("BARC.L", symbols::normalize_symbol("BARC.L", Some("XLON")));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_symbol appends the Yahoo suffix for Canadian exchanges"
#[test]
fn normalize_symbol_appends_the_yahoo_suffix_for_canadian_exchanges() {
    assert_eq!("XRE.TO", symbols::normalize_symbol("XRE", Some("XTSE")));
    assert_eq!("BTCW.V", symbols::normalize_symbol("BTCW", Some("XTSX")));
    assert_eq!("LOBE.CN", symbols::normalize_symbol("LOBE", Some("XCNQ")));
    assert_eq!("TSLA.NE", symbols::normalize_symbol("TSLA", Some("NEOE")));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_symbol writes Canadian units and share classes with a dash, suffixed once"
#[test]
fn normalize_symbol_writes_canadian_units_and_share_classes_with_a_dash_suffixed_once() {
    assert_eq!(
        "CSH-UN.TO",
        symbols::normalize_symbol("CSH.UN", Some("XTSE"))
    );
    assert_eq!(
        "CSH-UN.TO",
        symbols::normalize_symbol("CSH-UN", Some("XTSE"))
    );
    assert_eq!(
        "CSH-UN.TO",
        symbols::normalize_symbol("CSH-UN.TO", Some("XTSE"))
    );
    assert_eq!(
        "CSH-UN.TO",
        symbols::normalize_symbol("CSH.UN.TO", Some("XTSE"))
    );
    assert_eq!("CCL-B.TO", symbols::normalize_symbol("CCL.B", Some("XTSE")));
    assert_eq!(
        "CHE-UN.NE",
        symbols::normalize_symbol("CHE.UN", Some("NEOE"))
    );
    assert_eq!("XRE.TO", symbols::normalize_symbol("XRE.TO", Some("XTSE")));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "default_currency_for_exchange knows the European venues Yahoo names"
#[test]
fn default_currency_for_exchange_knows_the_european_venues_yahoo_names() {
    assert_eq!(Some("GBP"), symbols::default_currency_for_exchange("LSE"));
    assert_eq!(Some("EUR"), symbols::default_currency_for_exchange("FRA"));
    assert_eq!(Some("EUR"), symbols::default_currency_for_exchange("PAR"));
    assert_eq!(Some("CHF"), symbols::default_currency_for_exchange("SWX"));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_symbol writes a space-separated share class with a dash"
#[test]
fn normalize_symbol_writes_a_space_separated_share_class_with_a_dash() {
    assert_eq!("BRK-B", symbols::normalize_symbol("BRK B", None));
    assert_eq!("BRK-B", symbols::normalize_symbol("BRK B", Some("XNYS")));
    assert_eq!(
        "CSH-UN.TO",
        symbols::normalize_symbol("CSH UN", Some("XTSE"))
    );
    assert_eq!("AAPL", symbols::normalize_symbol("AAPL", None));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "normalize_symbol appends suffix to dotted symbols that do not already end with the configured suffix"
#[test]
fn normalize_symbol_appends_suffix_to_dotted_symbols_that_do_not_already_end_with_the_configured_suffix()
 {
    assert_eq!("BRK.A.NS", symbols::normalize_symbol("BRK.A", Some("XNSE")));
    assert_eq!("BRK.B.BO", symbols::normalize_symbol("BRK.B", Some("XBOM")));
}

// ================================
//  default_currency_for_exchange Tests
// ================================

/// Sure: test/models/provider/yahoo_finance_test.rb: "default_currency_for_exchange returns configured currency for known Yahoo exchange names"
#[test]
fn default_currency_for_exchange_returns_configured_currency_for_known_yahoo_exchange_names() {
    assert_eq!(Some("INR"), symbols::default_currency_for_exchange("NSE"));
    assert_eq!(Some("INR"), symbols::default_currency_for_exchange("BSE"));
    assert_eq!(Some("IDR"), symbols::default_currency_for_exchange("JKT"));
}

/// Sure: test/models/provider/yahoo_finance_test.rb: "default_currency_for_exchange returns nil for unknown exchanges"
#[test]
fn default_currency_for_exchange_returns_none_for_unknown_exchanges() {
    assert_eq!(None, symbols::default_currency_for_exchange("UNKNOWN"));
    assert_eq!(None, symbols::default_currency_for_exchange("NMS"));
}
