use std::collections::BTreeMap;

use analytics::{
    income_statement::{
        IncomeStatement,
        cash_flow_graph::{self, GroupBy},
    },
    scope::FamilyScope,
};
use axum::{
    Json, Router,
    extract::{FromRequest, OriginalUri, Path, Query, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch},
};
use kernel::{AppState, auth::CurrentUser, period::Period, periodable::RequestPeriod};
use serde_json::{Value, json};

use crate::{
    data::{self, parse_date},
    views, widgets,
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(dashboard))
        .route("/dashboard/cash_flow", get(cash_flow))
        .route("/dashboard/preferences", patch(update_preferences))
        .route(
            "/dashboard/sections/{section_key}/hidden",
            patch(update_section_hidden),
        )
}

async fn dashboard(
    State(state): State<AppState>,
    current: CurrentUser,
    RequestPeriod(period): RequestPeriod,
    OriginalUri(uri): OriginalUri,
) -> Response {
    let query = parse_query_pairs(uri.query());
    match data::build_dashboard_data(&state, &current, period, query).await {
        Ok(data) => views::render_dashboard(data, &state, &current).await,
        Err(error) => error.into_response(),
    }
}

async fn cash_flow(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(params): Query<BTreeMap<String, String>>,
) -> Response {
    if !current.user.preferences().preview_features_enabled() {
        return (StatusCode::FOUND, [(axum::http::header::LOCATION, "/")]).into_response();
    }
    let (Some(start_date), Some(end_date)) = (
        parse_date(params.get("start_date")),
        parse_date(params.get("end_date")),
    ) else {
        return invalid("invalid_period");
    };
    if start_date > end_date {
        return invalid("invalid_period");
    }
    let group_by_param = params
        .get("group_by")
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("category");
    let group_by = match GroupBy::parse(group_by_param) {
        Ok(group_by) => group_by,
        Err(_) => return invalid("invalid_group_by"),
    };
    let Ok(period) = Period::custom(start_date, end_date) else {
        return invalid("invalid_period");
    };
    let today = current.family.local_date(chrono::Utc::now());
    let timezone = current.family.resolved_time_zone();
    let family = match FamilyScope::load(&state.db, current.family.id, today).await {
        Ok(family) => family,
        Err(error) => return kernel::AppError::from(error).into_response(),
    };
    let statement = IncomeStatement::new(state.db.clone(), family, None);
    match cash_flow_graph::build(&statement, &period, group_by, today, timezone.name()).await {
        Ok(graph) => (
            [(axum::http::header::CACHE_CONTROL, "private, no-store")],
            Json(graph),
        )
            .into_response(),
        Err(error) => kernel::AppError::from(error).into_response(),
    }
}

async fn update_preferences(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    request: Request,
) -> Response {
    let json_request = is_json(&headers);
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), 64 * 1024).await else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let body: Value = if json_request {
        match serde_json::from_slice(&bytes) {
            Ok(body) => body,
            Err(_) => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
        }
    } else {
        let mut preferences = serde_json::Map::new();
        for (key, value) in form_urlencoded::parse(&bytes) {
            match key.as_ref() {
                "preferences[net_cash_account_ids][]" => {
                    let ids = preferences
                        .entry("net_cash_account_ids")
                        .or_insert_with(|| json!([]));
                    if let Some(ids) = ids.as_array_mut() {
                        ids.push(Value::String(value.into_owned()));
                    }
                }
                "preferences[cashflow_preview_enabled]" => {
                    preferences.insert(
                        "cashflow_preview_enabled".into(),
                        Value::String(value.into_owned()),
                    );
                }
                "preferences[cashflow_sankey_group_by]" => {
                    preferences.insert(
                        "cashflow_sankey_group_by".into(),
                        Value::String(value.into_owned()),
                    );
                }
                _ => {}
            }
        }
        json!({"preferences": preferences})
    };
    let Some(preferences) = body.get("preferences").filter(|value| value.is_object()) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let preferences = sanitize_preferences(preferences);
    let laid_out_order = Some(data::section_keys(
        &current.user.preferences().dashboard_section_order(),
    ));
    match kernel::models::User::update_dashboard_preferences(
        &state.db,
        current.user.id,
        &preferences,
        laid_out_order.as_deref(),
    )
    .await
    {
        Ok(()) if json_request => StatusCode::OK.into_response(),
        Ok(()) => {
            let location = headers
                .get(axum::http::header::REFERER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<axum::http::Uri>().ok())
                .filter(|uri| uri.path() == "/")
                .and_then(|uri| uri.query().map(|q| format!("/?{q}")))
                .unwrap_or_else(|| "/".to_owned());
            (
                StatusCode::SEE_OTHER,
                [(axum::http::header::LOCATION, location)],
            )
                .into_response()
        }
        Err(error) => kernel::AppError::from(error).into_response(),
    }
}

async fn update_section_hidden(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(section_key): Path<String>,
    OriginalUri(uri): OriginalUri,
    request: Request,
) -> Response {
    if !data::section_is_supported(&section_key) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let query = parse_query_pairs(uri.query());
    let content_type = request
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let mut body_pairs = Vec::new();
    let hidden = if content_type.starts_with("application/json") {
        Json::<Value>::from_request(request, &state)
            .await
            .ok()
            .and_then(|Json(value)| value.get("hidden").and_then(parse_boolean))
    } else if content_type.starts_with("application/x-www-form-urlencoded") {
        let bytes = axum::body::to_bytes(request.into_body(), 64 * 1024)
            .await
            .ok();
        if let Some(bytes) = bytes {
            body_pairs = form_urlencoded::parse(&bytes)
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
        }
        body_pairs
            .iter()
            .find(|(k, _)| k == "hidden")
            .and_then(|(_, value)| parse_boolean(&Value::String(value.clone())))
    } else {
        None
    }
    .or_else(|| {
        query
            .iter()
            .find(|(key, _)| key == "hidden")
            .and_then(|(_, value)| parse_boolean(&Value::String(value.clone())))
    });
    let Some(hidden) = hidden else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    // Resolved before the change: hiding the spending widget would otherwise skip resolving
    // its own filter on the way out.
    let all_params: Vec<(String, String)> =
        query.iter().chain(body_pairs.iter()).cloned().collect();
    let spending_ids = if all_params
        .iter()
        .any(|(key, _)| key.trim_end_matches("[]") == "spending_category_ids")
    {
        let widget_hidden = current
            .user
            .preferences()
            .dashboard_hidden_sections()
            .iter()
            .any(|key| key == "spending_trend");
        match widgets::resolve_category_ids(&state, &current, &all_params, widget_hidden).await {
            Ok(ids) => Some(ids.unwrap_or_default()),
            Err(error) => return error.into_response(),
        }
    } else {
        None
    };
    if let Err(error) = kernel::models::User::update_dashboard_section_hidden(
        &state.db,
        current.user.id,
        &section_key,
        hidden,
    )
    .await
    {
        return kernel::AppError::from(error).into_response();
    }
    let flag = if hidden {
        "hidden_section"
    } else {
        "shown_section"
    };
    let body_keys: Vec<_> = body_pairs
        .iter()
        .map(|(key, _)| key.trim_end_matches("[]").to_owned())
        .collect();
    let mut preserved: Vec<(String, String)> = query
        .into_iter()
        .filter(|(key, _)| {
            is_dashboard_view_param(key)
                && !body_keys
                    .iter()
                    .any(|body_key| body_key == key.trim_end_matches("[]"))
        })
        .chain(
            body_pairs
                .into_iter()
                .filter(|(key, _)| is_dashboard_view_param(key)),
        )
        .collect();
    if let Some(ids) = spending_ids {
        preserved.retain(|(key, _)| key.trim_end_matches("[]") != "spending_category_ids");
        preserved.extend(
            ids.into_iter()
                .map(|id| ("spending_category_ids[]".to_owned(), id)),
        );
    }
    preserved.push(("customize".to_string(), "true".to_string()));
    preserved.push((flag.to_string(), section_key));
    let location = format!(
        "/?{}",
        form_urlencoded::Serializer::new(String::new())
            .extend_pairs(preserved)
            .finish()
    );
    (
        StatusCode::SEE_OTHER,
        [(axum::http::header::LOCATION, location)],
    )
        .into_response()
}

pub(crate) fn is_dashboard_view_param(key: &str) -> bool {
    matches!(
        key.trim_end_matches("[]"),
        "start_date"
            | "end_date"
            | "period"
            | "money_flow_month"
            | "spending_month"
            | "spending_compare_months"
            | "cashflow_month"
            | "money_flow_account_ids"
            | "spending_category_ids"
            | "cashflow_account_ids"
    )
}

fn parse_query_pairs(query: Option<&str>) -> Vec<(String, String)> {
    query
        .map(|query| {
            form_urlencoded::parse(query.as_bytes())
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

fn invalid(error: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"error": error})),
    )
        .into_response()
}

fn sanitize_preferences(input: &Value) -> Value {
    let mut output = serde_json::Map::new();
    if let Some(value) = input
        .get("collapsed_sections")
        .filter(|value| value.is_object())
    {
        output.insert("collapsed_sections".to_string(), value.clone());
    }
    if let Some(value) = input.get("cashflow_preview_enabled") {
        output.insert(
            "cashflow_preview_enabled".to_string(),
            json!(parse_boolean(value).unwrap_or(false)),
        );
    }
    if let Some(value) = input.get("section_order").filter(|value| value.is_array()) {
        output.insert("section_order".to_string(), value.clone());
    }
    if let Some(value) = input
        .get("dashboard_section_layout")
        .filter(|value| value.is_object())
    {
        output.insert("dashboard_section_layout".to_string(), value.clone());
    }
    if let Some(ids) = input.get("net_cash_account_ids").and_then(Value::as_array) {
        // A blank id lets unchecking every account save an empty selection.
        let ids: Vec<Value> = ids
            .iter()
            .filter(|id| id.as_str().is_none_or(|text| !text.trim().is_empty()))
            .filter(|id| !id.is_null())
            .cloned()
            .collect();
        output.insert("net_cash_account_ids".to_string(), Value::Array(ids));
    }
    if input
        .get("cashflow_sankey_group_by")
        .and_then(Value::as_str)
        .is_some_and(|value| matches!(value, "category" | "account"))
    {
        output.insert(
            "cashflow_sankey_group_by".to_string(),
            input["cashflow_sankey_group_by"].clone(),
        );
    }
    Value::Object(output)
}

fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"))
}

fn parse_boolean(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(value) => Some(*value),
        Value::String(value) => Some(!matches!(
            value.as_str(),
            "" | "0" | "f" | "F" | "false" | "FALSE" | "off" | "OFF"
        )),
        Value::Number(value) => value.as_f64().map(|number| number != 0.0),
        _ => None,
    }
}
