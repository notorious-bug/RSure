use std::collections::HashMap;

use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch};
use axum::{Json, Router};
use chrono::Utc;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::error::AppError;
use kernel::money::Currency;
use rust_decimal::prelude::ToPrimitive;
use serde_json::json;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/currencies/{id}", get(currency))
        .route(
            "/current_session",
            patch(current_session).put(current_session),
        )
}

async fn currency(Path(id): Path<String>) -> Response {
    let Some(currency) = Currency::find(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    Json(json!({
        "name": currency.name,
        "priority": currency.priority,
        "iso_code": currency.iso_code,
        "iso_numeric": currency.iso_numeric,
        "html_code": currency.html_code,
        "symbol": currency.symbol,
        "minor_unit": currency.minor_unit,
        "minor_unit_conversion": currency.minor_unit_conversion,
        "smallest_denomination": currency.smallest_denomination,
        "separator": currency.separator,
        "delimiter": currency.delimiter,
        "default_format": currency.default_format,
        "default_precision": currency.default_precision,
        "step": currency.step().to_f64(),
    }))
    .into_response()
}

async fn current_session(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<HashMap<String, String>>,
) -> Result<StatusCode, AppError> {
    if fields.get("current_session[tab_key]").map(String::as_str) == Some("account_sidebar_tab")
        && let Some(value) = fields
            .get("current_session[tab_value]")
            .filter(|value| !value.trim().is_empty())
    {
        sqlx::query(
            "UPDATE sessions
             SET data = COALESCE(data, '{}'::jsonb) || jsonb_build_object(
               'tab_preferences', COALESCE(data->'tab_preferences', '{}'::jsonb)
                                  || jsonb_build_object('account_sidebar_tab', $1::text)
             ), updated_at = $2
             WHERE id = $3 AND user_id = $4",
        )
        .bind(value)
        .bind(Utc::now().naive_utc())
        .bind(current.session.id)
        .bind(current.user.id)
        .execute(&state.db)
        .await?;
    }
    Ok(StatusCode::OK)
}
