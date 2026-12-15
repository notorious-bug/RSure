//! WS-24: investments: trades, holdings, cost basis and portfolio. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

use kernel::AppState;

pub mod engine;
pub mod holding;
pub mod investment;
pub mod security;
pub mod trade;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
