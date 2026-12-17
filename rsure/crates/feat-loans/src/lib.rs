//! WS-25: loans: amortization, payoff and simulator. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

use kernel::AppState;

pub mod engine;
pub mod helpers;
pub mod loan;
pub mod rate_changes;
pub mod store;
pub mod web;

pub fn routes() -> axum::Router<AppState> {
    web::routes()
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    web::register_hooks(hooks);
}
