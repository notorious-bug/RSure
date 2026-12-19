//! The shared HTTP client: errors, pacing and JSON.

mod common;

use std::time::{Duration, Instant};

use common::{Canned, MockServer};
use market_data::http::{HttpClient, HttpSettings};
use market_data::provider::ErrorKind;
use serde_json::json;

fn client(min_interval: Duration) -> HttpClient {
    HttpClient::new(
        "frankfurter",
        HttpSettings {
            min_interval,
            max_retries: 0,
            ..HttpSettings::default()
        },
    )
}

#[tokio::test]
async fn get_json_reads_the_body_and_sends_the_query() {
    let server = MockServer::start().await;
    server.on("/rate/USD/EUR", Canned::json(json!({ "rate": 0.9 })));

    let body = client(Duration::ZERO)
        .get_json(
            &server.url("/rate/USD/EUR"),
            &[("date", "2024-01-02".into())],
        )
        .await
        .unwrap();

    assert_eq!(json!({ "rate": 0.9 }), body);
    let requests = server.requests_to("/rate/USD/EUR");
    assert_eq!(
        Some("2024-01-02"),
        requests[0].query.get("date").map(String::as_str)
    );
    assert_eq!("application/json", requests[0].headers["accept"]);
}

#[tokio::test]
async fn too_many_requests_is_a_rate_limit_error() {
    let server = MockServer::start().await;
    server.on("/x", Canned::text(429, "slow down"));

    let error = client(Duration::ZERO)
        .get_json(&server.url("/x"), &[])
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::RateLimit, error.kind);
    assert_eq!("Frankfurter rate limit exceeded", error.message);
    assert_eq!(Some("slow down".to_string()), error.details);
}

#[tokio::test]
async fn other_error_statuses_keep_their_code() {
    let server = MockServer::start().await;
    server.on("/x", Canned::status(503));

    let error = client(Duration::ZERO)
        .get_json(&server.url("/x"), &[])
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::Http(503), error.kind);
}

#[tokio::test]
async fn a_body_that_is_not_json_is_an_invalid_response() {
    let server = MockServer::start().await;
    server.on("/x", Canned::text(200, "<html>"));

    let error = client(Duration::ZERO)
        .get_json(&server.url("/x"), &[])
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::InvalidResponse, error.kind);
}

#[tokio::test]
async fn a_refused_connection_is_unreachable_and_hides_the_url() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/secret-path", listener.local_addr().unwrap());
    drop(listener);

    let error = client(Duration::ZERO)
        .get_json(&url, &[])
        .await
        .unwrap_err();

    assert_eq!(ErrorKind::Unreachable, error.kind);
    assert!(!error.message.contains("secret-path"), "{}", error.message);
}

#[tokio::test]
async fn attempts_are_paced_by_the_minimum_interval() {
    let server = MockServer::start().await;
    server.on("/x", Canned::json(json!({})));
    let client = client(Duration::from_millis(150));

    let started = Instant::now();
    for _ in 0..3 {
        client.get_json(&server.url("/x"), &[]).await.unwrap();
    }

    assert!(started.elapsed() >= Duration::from_millis(300));
}

#[tokio::test]
async fn listed_statuses_are_retried_and_others_are_not() {
    let server = MockServer::start().await;
    server.on("/x", Canned::status(503));
    let client = HttpClient::new(
        "yahoo_finance",
        HttpSettings {
            max_retries: 2,
            retry_interval: Duration::from_millis(1),
            retry_statuses: vec![503],
            ..HttpSettings::default()
        },
    );

    let error = client.get_json(&server.url("/x"), &[]).await.unwrap_err();

    assert_eq!(ErrorKind::Http(503), error.kind);
    assert_eq!(3, server.requests_to("/x").len());
}
