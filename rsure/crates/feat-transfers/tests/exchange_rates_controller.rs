//! Port of Sure's `test/controllers/exchange_rates_controller_test.rb`: `GET /exchange_rate`.

mod common_e;

use axum::http::StatusCode;
use chrono::Days;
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
async fn returns_rate_for_different_currencies() {
    let signed = SignedIn::admin().await;
    let today = family_today(&signed.db).await;
    insert_exchange_rate(&signed.db, "EUR", "USD", today, Decimal::new(12, 1)).await;
    let on = today.to_string();

    let (code, json) = get_rate(&signed, &[("from", "EUR"), ("to", "USD"), ("date", &on)]).await;

    assert_eq!(code, StatusCode::OK);
    assert!(json["rate"].is_f64(), "the rate is a float");
    assert_eq!(json["rate"].as_f64(), Some(1.2));
}

#[tokio::test]
async fn returns_same_currency_flag_for_matching_currencies() {
    let signed = SignedIn::admin().await;

    let (code, json) = get_rate(&signed, &[("from", "USD"), ("to", "USD")]).await;

    assert_eq!(code, StatusCode::OK);
    assert_eq!(json["same_currency"], Value::Bool(true));
    assert_eq!(json["rate"].as_f64(), Some(1.0));
}

#[tokio::test]
async fn uses_provided_date_for_rate_lookup() {
    let signed = SignedIn::admin().await;
    let today = family_today(&signed.db).await;
    let custom_date = today.checked_sub_days(Days::new(3)).expect("a date");
    insert_exchange_rate(&signed.db, "EUR", "USD", custom_date, Decimal::new(125, 2)).await;
    let on = custom_date.to_string();

    let (code, json) = get_rate(&signed, &[("from", "EUR"), ("to", "USD"), ("date", &on)]).await;

    assert_eq!(code, StatusCode::OK);
    assert_eq!(json["rate"].as_f64(), Some(1.25));
}

#[tokio::test]
async fn defaults_to_current_date_when_not_provided() {
    let signed = SignedIn::admin().await;
    let today = family_today(&signed.db).await;
    insert_exchange_rate(&signed.db, "EUR", "USD", today, Decimal::new(12, 1)).await;

    let (code, json) = get_rate(&signed, &[("from", "EUR"), ("to", "USD")]).await;

    assert_eq!(code, StatusCode::OK);
    assert_eq!(json["rate"].as_f64(), Some(1.2));
}

#[tokio::test]
async fn returns_400_when_from_currency_is_missing() {
    let signed = SignedIn::admin().await;

    let (code, json) = get_rate(&signed, &[("to", "USD")]).await;

    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(json["error"], "from and to currencies are required");
}

#[tokio::test]
async fn returns_400_when_to_currency_is_missing() {
    let signed = SignedIn::admin().await;

    let (code, json) = get_rate(&signed, &[("from", "EUR")]).await;

    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(json["error"], "from and to currencies are required");
}

#[tokio::test]
async fn returns_400_on_invalid_date_format() {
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
async fn returns_404_when_rate_not_found() {
    let signed = SignedIn::admin().await;
    let today = family_today(&signed.db).await;
    let on = today.to_string();

    let (code, json) = get_rate(&signed, &[("from", "EUR"), ("to", "USD"), ("date", &on)]).await;

    assert_eq!(code, StatusCode::NOT_FOUND);
    assert_eq!(json["error"], "Exchange rate not found");
}

#[tokio::test]
async fn handles_uppercase_and_lowercase_currency_codes() {
    let signed = SignedIn::admin().await;
    let today = family_today(&signed.db).await;
    insert_exchange_rate(&signed.db, "EUR", "USD", today, Decimal::new(12, 1)).await;

    let (code, json) = get_rate(&signed, &[("from", "eur"), ("to", "usd")]).await;

    assert_eq!(code, StatusCode::OK);
    assert_eq!(json["rate"].as_f64(), Some(1.2));
}

// Sure's "returns numeric rate even when object has rate method" stubs
// `ExchangeRate.find_or_fetch_rate` to return an OpenStruct. The stored rate is always a
// Decimal here, so there is no second return shape to port; the float is asserted above.

#[tokio::test]
async fn returns_error_when_find_or_fetch_rate_raises() {
    // Sure stubs the lookup to raise. The closest real failure is the lookup itself failing,
    // so the table is renamed away: the session still loads, the rate query does not.
    let signed = SignedIn::admin().await;
    sqlx::query("ALTER TABLE exchange_rates RENAME TO exchange_rates_unavailable")
        .execute(&*signed.db)
        .await
        .expect("table renamed");

    let (code, json) = get_rate(&signed, &[("from", "EUR"), ("to", "USD")]).await;

    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(json["error"], "Failed to fetch exchange rate");
}
