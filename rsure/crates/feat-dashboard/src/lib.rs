//! WS-20: dashboard routes and page data.

mod data;
mod exchange_rate_notes;
mod financial_sections;
mod routes;
mod widgets;

pub mod views;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    routes::routes()
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
