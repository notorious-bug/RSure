//! `BudgetsController`.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use kernel::AppState;

pub async fn index(State(_state): State<AppState>) -> Response {
    StatusCode::NOT_IMPLEMENTED.into_response()
}
pub async fn picker() -> Response {
    StatusCode::NOT_IMPLEMENTED.into_response()
}
pub async fn show() -> Response {
    StatusCode::NOT_IMPLEMENTED.into_response()
}
pub async fn update() -> Response {
    StatusCode::NOT_IMPLEMENTED.into_response()
}
pub async fn edit() -> Response {
    StatusCode::NOT_IMPLEMENTED.into_response()
}
pub async fn copy_previous() -> Response {
    StatusCode::NOT_IMPLEMENTED.into_response()
}
