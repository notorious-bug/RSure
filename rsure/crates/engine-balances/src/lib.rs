//! WS-12: balance engine and account sync. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

pub mod cache;
pub mod calc;
pub mod diagnostics;
pub mod facts;
pub mod materializer;
pub mod sql;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
