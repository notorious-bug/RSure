//! WS-21: reports page. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

use kernel::AppState;

pub mod calculations;
mod export;
mod investments;
mod preferences;
mod report_data;
mod report_period;
pub mod report_transactions;
mod request;
mod routes;
mod section_views;
pub mod views;

pub fn routes() -> axum::Router<AppState> {
    routes::routes()
}

/// CSV downloads accept either a session or a read-scoped API key.
pub fn public_routes() -> axum::Router<AppState> {
    routes::public_routes()
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
