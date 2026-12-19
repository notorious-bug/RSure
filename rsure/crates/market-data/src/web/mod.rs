//! The Hosting settings page, market data and sync parts (`Settings::HostingsController`).

pub mod hosting;

use axum::Router;
use kernel::AppState;

pub fn routes() -> Router<AppState> {
    hosting::routes()
}
