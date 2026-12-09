//! The JSON the categories endpoints answer with (Sure's `categories/_category.json.jbuilder` and
//! the error body of `categories_controller#create`).

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use kernel::models::Category;
use serde_json::{Value, json};

use crate::pickers::category_select;

/// `201 Created` with the category and the option the quick create inserts into its list.
pub(super) fn created(category: &Category) -> Response {
    let body = json!({
        "id": category.id,
        "name": category.name,
        "color": category.color,
        "html": category_select::option(category, true).0,
    });
    (StatusCode::CREATED, Json(body)).into_response()
}

/// `422 Unprocessable Entity` with the messages the form would show.
pub(super) fn errors(messages: &[String]) -> Response {
    let body: Value = json!({ "errors": messages });
    (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response()
}
