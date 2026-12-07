//! WS-15: income statement, cash flow and investment statement queries. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
