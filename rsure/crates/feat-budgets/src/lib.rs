//! WS-22: budgets. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

pub mod budget;
pub mod budget_category;
pub mod cash;
pub mod family;
pub mod records;
pub mod rollover;
pub mod search;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
