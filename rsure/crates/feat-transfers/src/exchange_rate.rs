//! `ExchangeRatesController#show`: the stored exchange rate between two currencies, as JSON for the
//! transfer form. It reads stored rates only and never asks a provider.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use chrono::NaiveDate;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::fx;
use kernel::period::today_in;
use rust_decimal::prelude::ToPrimitive;
use serde_json::json;

const MISSING_CURRENCIES: &str = "from and to currencies are required";
const INVALID_DATE: &str = "Invalid date format";
const LOOKUP_FAILED: &str = "Failed to fetch exchange rate";
const RATE_NOT_FOUND: &str = "Exchange rate not found";

/// The `GET /exchange_rate` route.
pub fn routes() -> axum::Router<AppState> {
    axum::Router::new().route("/exchange_rate", get(show))
}

async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let (Some(from), Some(to)) = (present(&params, "from"), present(&params, "to")) else {
        return failure(StatusCode::BAD_REQUEST, MISSING_CURRENCIES);
    };
    let from = from.to_uppercase();
    let to = to.to_uppercase();

    if from == to {
        return Json(json!({ "rate": 1.0, "same_currency": true })).into_response();
    }

    let date = match present(&params, "date") {
        Some(text) => match parse_date(text) {
            Some(date) => date,
            None => return failure(StatusCode::BAD_REQUEST, INVALID_DATE),
        },
        None => today_in(current.family.timezone.as_deref().unwrap_or("")),
    };

    let stored = match fx::find_rate(&state.db, &from, &to, date).await {
        Ok(stored) => stored,
        Err(_) => return failure(StatusCode::BAD_REQUEST, LOOKUP_FAILED),
    };
    let Some(rate) = stored else {
        return failure(StatusCode::NOT_FOUND, RATE_NOT_FOUND);
    };
    match rate.rate.to_f64() {
        Some(rate) => Json(json!({ "rate": rate })).into_response(),
        None => failure(StatusCode::BAD_REQUEST, LOOKUP_FAILED),
    }
}

/// A parameter's value when it is present, as Rails' `params[...].present?`: blank text counts as
/// absent.
fn present<'a>(params: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
}

/// An ISO date (`2026-12-07`). Ruby's `Date.parse` is more lenient; only the ISO form is accepted.
fn parse_date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok()
}

fn failure(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}
