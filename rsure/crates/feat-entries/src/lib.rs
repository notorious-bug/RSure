//! WS-11: transactions, valuations and the activity feed. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

pub mod service;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
