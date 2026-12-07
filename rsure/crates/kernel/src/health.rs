//! `GET /up`, the health check (Rails' `rails/health#show`).

use axum::extract::State;
use axum::http::StatusCode;

use crate::AppState;

/// 200 when the server is up and the database answers, 503 when it doesn't.
pub async fn up(State(state): State<AppState>) -> (StatusCode, &'static str) {
    match sqlx::query("SELECT 1").execute(&state.db).await {
        Ok(_) => (StatusCode::OK, "ok"),
        Err(error) => {
            tracing::error!(%error, "health check: the database is unreachable");
            (StatusCode::SERVICE_UNAVAILABLE, "database unreachable")
        }
    }
}
