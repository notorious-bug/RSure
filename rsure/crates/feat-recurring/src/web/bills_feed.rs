//! WS-23b: bills_feed pages (see plan/workstreams/WS-23-recurring-bills.md).

use axum::Router;
use kernel::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
}
