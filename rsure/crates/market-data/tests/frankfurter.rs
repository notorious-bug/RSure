//! Ported from test/models/provider/frankfurter_test.rb. The provider points at a `MockServer`
//! instead of stubbing `get_json`: where Sure asserts a call never happens, these assert the
//! server received no request.

mod common;

use std::net::TcpListener;
use std::time::Duration;

use chrono::NaiveDate;
use common::{Canned, MockServer, Recorded};
use market_data::provider::{ErrorKind, ExchangeRateProvider};
use market_data::providers::frankfurter::Frankfurter;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::json;

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

/// `Provider::Frankfurter.new`, pointed at the mock server with no pause between requests.
fn provider(server: &MockServer) -> Frankfurter {
    Frankfurter::with_options(&server.base_url, Duration::from_secs(20), 3)
        .with_min_interval(Duration::ZERO)
}

fn param<'a>(request: &'a Recorded, key: &str) -> Option<&'a str> {
    request.query.get(key).map(String::as_str)
}

/// The one request the server received for `path`.
fn single_request(server: &MockServer, path: &str) -> Recorded {
    let requests = server.requests_to(path);
    assert_eq!(1, requests.len(), "requests to {path}");
    requests[0].clone()
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rate returns 1.0 for the same currency without calling the API"
#[tokio::test]
async fn fetch_exchange_rate_returns_1_0_for_the_same_currency_without_calling_the_api() {
    let server = MockServer::start().await;

    let rate = provider(&server)
        .fetch_exchange_rate("USD", "USD", date(2024, 6, 10))
        .await
        .unwrap();

    assert!(server.requests().is_empty());
    assert_eq!(Decimal::ONE, rate.rate);
    assert_eq!("USD", rate.from);
    assert_eq!("USD", rate.to);
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rates returns 1.0 rates for every date in range for the same currency"
#[tokio::test]
async fn fetch_exchange_rates_returns_1_0_rates_for_every_date_in_range_for_the_same_currency() {
    let server = MockServer::start().await;

    let rates = provider(&server)
        .fetch_exchange_rates("EUR", "EUR", date(2024, 6, 7), date(2024, 6, 10))
        .await
        .unwrap();

    assert!(server.requests().is_empty());
    assert_eq!(4, rates.len());
    assert!(rates.iter().all(|rate| rate.rate == Decimal::ONE));
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rate treats mixed-case same currency as the same-currency shortcut"
#[tokio::test]
async fn fetch_exchange_rate_treats_mixed_case_same_currency_as_the_same_currency_shortcut() {
    let server = MockServer::start().await;

    let rate = provider(&server)
        .fetch_exchange_rate("usd", "USD", date(2024, 6, 10))
        .await
        .unwrap();

    assert!(server.requests().is_empty());
    assert_eq!(Decimal::ONE, rate.rate);
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rate strips non-letter characters from currency codes before building the URL path"
#[tokio::test]
async fn fetch_exchange_rate_strips_non_letter_characters_from_currency_codes_before_building_the_url_path()
 {
    let server = MockServer::start().await;
    server.on(
        "/rate/USD/INR",
        Canned::json(json!({ "date": "2024-06-05", "base": "USD", "quote": "INR", "rate": 83.1 })),
    );

    let rate = provider(&server)
        .fetch_exchange_rate("US/../D", "IN;R", date(2024, 6, 5))
        .await
        .unwrap();

    assert_eq!("USD", rate.from);
    assert_eq!("INR", rate.to);
    let request = single_request(&server, "/rate/USD/INR");
    assert_eq!(Some("2024-06-05"), param(&request, "date"));
}

/// Sure: test/models/provider/frankfurter_test.rb: "usd_cross? is false, as Frankfurter converts any pair itself"
#[tokio::test]
async fn usd_cross_is_false_as_frankfurter_converts_any_pair_itself() {
    let server = MockServer::start().await;

    assert!(!provider(&server).usd_cross());
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rate returns the direct cross-rate for a real pair"
#[tokio::test]
async fn fetch_exchange_rate_returns_the_direct_cross_rate_for_a_real_pair() {
    let server = MockServer::start().await;
    server.on(
        "/rate/INR/CAD",
        Canned::json(
            json!({ "date": "2024-06-05", "base": "INR", "quote": "CAD", "rate": 0.01484 }),
        ),
    );

    let rate = provider(&server)
        .fetch_exchange_rate("INR", "CAD", date(2024, 6, 5))
        .await
        .unwrap();

    assert_eq!(date(2024, 6, 5), rate.date);
    assert_eq!(dec!(0.01484), rate.rate);
    assert_eq!("INR", rate.from);
    assert_eq!("CAD", rate.to);
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rate matches a lowercase target currency against Frankfurter's uppercase response"
#[tokio::test]
async fn fetch_exchange_rate_matches_a_lowercase_target_currency_against_frankfurters_uppercase_response()
 {
    let server = MockServer::start().await;
    server.on(
        "/rate/USD/INR",
        Canned::json(json!({ "date": "2024-06-05", "base": "USD", "quote": "INR", "rate": 83.1 })),
    );

    let rate = provider(&server)
        .fetch_exchange_rate("usd", "inr", date(2024, 6, 5))
        .await
        .unwrap();

    assert_eq!(dec!(83.1), rate.rate);
    assert_eq!("USD", rate.from);
    assert_eq!("INR", rate.to);
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rate uses whatever date Frankfurter's own carry-forward returns"
#[tokio::test]
async fn fetch_exchange_rate_uses_whatever_date_frankfurters_own_carry_forward_returns() {
    // The response date may differ from the requested one; it is trusted as given.
    let server = MockServer::start().await;
    server.on(
        "/rate/USD/INR",
        Canned::json(json!({ "date": "2024-06-03", "base": "USD", "quote": "INR", "rate": 91.0 })),
    );

    let rate = provider(&server)
        .fetch_exchange_rate("USD", "INR", date(2024, 6, 5))
        .await
        .unwrap();

    assert_eq!(date(2024, 6, 3), rate.date);
    assert_eq!(dec!(91.0), rate.rate);
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rate fails without raising when the API call errors"
#[tokio::test]
async fn fetch_exchange_rate_fails_without_raising_when_the_api_call_errors() {
    let server = MockServer::start().await;
    server.on("/rate/USD/INR", Canned::status(500));

    let error = provider(&server)
        .fetch_exchange_rate("USD", "INR", date(2024, 6, 5))
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::Http(500), error.kind);
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rate fails without raising when the response is missing a rate"
#[tokio::test]
async fn fetch_exchange_rate_fails_without_raising_when_the_response_is_missing_a_rate() {
    let server = MockServer::start().await;
    server.on(
        "/rate/USD/INR",
        Canned::json(json!({ "date": "2024-06-05", "base": "USD", "quote": "INR" })),
    );

    let error = provider(&server)
        .fetch_exchange_rate("USD", "INR", date(2024, 6, 5))
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::InvalidResponse, error.kind);
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rates returns a sorted range of rates"
#[tokio::test]
async fn fetch_exchange_rates_returns_a_sorted_range_of_rates() {
    let server = MockServer::start().await;
    server.on(
        "/rates",
        Canned::json(json!([
            { "date": "2024-06-05", "base": "INR", "quote": "CAD", "rate": 0.0148 },
            { "date": "2024-06-06", "base": "INR", "quote": "CAD", "rate": 0.0149 },
            { "date": "2024-06-09", "base": "INR", "quote": "CAD", "rate": 0.0150 }
        ])),
    );

    let rates = provider(&server)
        .fetch_exchange_rates("INR", "CAD", date(2024, 6, 5), date(2024, 6, 9))
        .await
        .unwrap();

    assert_eq!(3, rates.len());
    let dates: Vec<NaiveDate> = rates.iter().map(|rate| rate.date).collect();
    let mut sorted = dates.clone();
    sorted.sort();
    assert_eq!(sorted, dates);
    assert_eq!(date(2024, 6, 5), rates.first().unwrap().date);
    assert_eq!(date(2024, 6, 9), rates.last().unwrap().date);

    let request = single_request(&server, "/rates");
    assert_eq!(Some("INR"), param(&request, "base"));
    assert_eq!(Some("CAD"), param(&request, "quotes"));
    assert_eq!(Some("2024-06-05"), param(&request, "from"));
    assert_eq!(Some("2024-06-09"), param(&request, "to"));
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rates includes every calendar day (v2 carries weekends/holidays forward itself)"
#[tokio::test]
async fn fetch_exchange_rates_includes_every_calendar_day_v2_carries_weekends_holidays_forward_itself()
 {
    let server = MockServer::start().await;
    server.on(
        "/rates",
        Canned::json(json!([
            { "date": "2024-03-16", "base": "INR", "quote": "CAD", "rate": 0.01631 },
            { "date": "2024-03-17", "base": "INR", "quote": "CAD", "rate": 0.01631 }
        ])),
    );

    let rates = provider(&server)
        .fetch_exchange_rates("INR", "CAD", date(2024, 3, 16), date(2024, 3, 17))
        .await
        .unwrap();

    assert_eq!(2, rates.len());
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rates ignores entries for a different quote currency"
#[tokio::test]
async fn fetch_exchange_rates_ignores_entries_for_a_different_quote_currency() {
    let server = MockServer::start().await;
    server.on(
        "/rates",
        Canned::json(json!([
            { "date": "2024-06-07", "base": "INR", "quote": "CAD", "rate": 0.0148 },
            { "date": "2024-06-07", "base": "INR", "quote": "USD", "rate": 0.012 }
        ])),
    );

    let rates = provider(&server)
        .fetch_exchange_rates("INR", "CAD", date(2024, 6, 7), date(2024, 6, 9))
        .await
        .unwrap();

    assert_eq!(1, rates.len());
    assert_eq!("CAD", rates[0].to);
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rates fails without raising when the response is not an array"
#[tokio::test]
async fn fetch_exchange_rates_fails_without_raising_when_the_response_is_not_an_array() {
    let server = MockServer::start().await;
    server.on(
        "/rates",
        Canned::json(json!({ "status": 422, "message": "invalid currency" })),
    );

    let error = provider(&server)
        .fetch_exchange_rates("INR", "CAD", date(2024, 6, 5), date(2024, 6, 9))
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::InvalidResponse, error.kind);
}

/// Sure: test/models/provider/frankfurter_test.rb: "fetch_exchange_rates fails without raising on a network error"
#[tokio::test]
async fn fetch_exchange_rates_fails_without_raising_on_a_network_error() {
    // Bind and release a port so nothing listens on it: the connection is refused.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let provider = Frankfurter::with_options(&base_url, Duration::from_secs(5), 0)
        .with_min_interval(Duration::ZERO);

    let error = provider
        .fetch_exchange_rates("INR", "CAD", date(2024, 6, 5), date(2024, 6, 9))
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::Unreachable, error.kind);
}

// Sure: "healthy? returns true when the currencies endpoint responds", "healthy? fails when the
// currencies endpoint returns nothing" and "usage reports a free, keyless plan" are not ported:
// `healthy?` and `usage` are for Sure's provider settings panel, which RSure does not port.

/// Sure: test/models/provider/frankfurter_test.rb: "max_history_days is nil (unbounded)"
#[tokio::test]
async fn max_history_days_is_nil_unbounded() {
    let server = MockServer::start().await;

    assert_eq!(None, provider(&server).max_history_days());
}
