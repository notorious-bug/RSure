//! Port of the `exchange_rate endpoint ...` tests of Sure's `test/controllers/transfers_controller_test.rb`.
//! Sure stubs `ExchangeRate.find_or_fetch_rate` in two of them; here the stored rate is inserted
//! instead, which is what the stub stood for.

mod common_e;

use axum::http::StatusCode;
use common_e::{SignedIn, body, family_today, form, insert_exchange_rate, status};
use rust_decimal::Decimal;
use serde_json::Value;

/// Sends `GET /exchange_rate` with `params` and returns the status and the JSON body.
async fn get_rate(signed: &SignedIn, params: &[(&str, &str)]) -> (StatusCode, Value) {
    let response = signed
        .get(&format!("/exchange_rate?{}", form(params)))
        .await;
    let code = status(&response);
    let json = serde_json::from_str(&body(response).await).expect("JSON body");
    (code, json)
}

#[tokio::test]
async fn exchange_rate_endpoint_returns_400_when_from_currency_is_missing() {
    let signed = SignedIn::admin().await;

    let (code, json) = get_rate(&signed, &[("to", "USD")]).await;

    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(json["error"], "from and to currencies are required");
}

#[tokio::test]
async fn exchange_rate_endpoint_returns_400_when_to_currency_is_missing() {
    let signed = SignedIn::admin().await;

    let (code, json) = get_rate(&signed, &[("from", "EUR")]).await;

    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(json["error"], "from and to currencies are required");
}

#[tokio::test]
async fn exchange_rate_endpoint_returns_400_on_invalid_date_format() {
    let signed = SignedIn::admin().await;

    let (code, json) = get_rate(
        &signed,
        &[("from", "EUR"), ("to", "USD"), ("date", "not-a-date")],
    )
    .await;

    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(json["error"], "Invalid date format");
}

#[tokio::test]
async fn exchange_rate_endpoint_returns_rate_for_different_currencies() {
    let signed = SignedIn::admin().await;
    let today = family_today(&signed.db).await;
    insert_exchange_rate(&signed.db, "USD", "EUR", today, Decimal::new(92, 2)).await;
    let on = today.to_string();

    let (code, json) = get_rate(&signed, &[("from", "USD"), ("to", "EUR"), ("date", &on)]).await;

    assert_eq!(code, StatusCode::OK);
    assert_eq!(json["rate"].as_f64(), Some(0.92));
}

#[tokio::test]
async fn exchange_rate_endpoint_returns_error_when_exchange_rate_unavailable() {
    let signed = SignedIn::admin().await;
    let today = family_today(&signed.db).await;
    let on = today.to_string();

    let (code, json) = get_rate(&signed, &[("from", "USD"), ("to", "EUR"), ("date", &on)]).await;

    assert_eq!(code, StatusCode::NOT_FOUND);
    assert_eq!(json["error"], "Exchange rate not found");
}

#[tokio::test]
async fn exchange_rate_endpoint_returns_same_currency_for_matching_currencies() {
    let signed = SignedIn::admin().await;

    let (code, json) = get_rate(&signed, &[("from", "USD"), ("to", "USD")]).await;

    assert_eq!(code, StatusCode::OK);
    assert_eq!(json["same_currency"], Value::Bool(true));
    assert_eq!(json["rate"].as_f64(), Some(1.0));
}
