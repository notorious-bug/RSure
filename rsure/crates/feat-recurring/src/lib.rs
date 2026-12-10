//! WS-23: recurring transactions and bills. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.
//!
//! - `engine`: recurrence rules, schedules, detection, occurrence generation, matching and
//!   allocation, the paycheck planner and the jobs (WS-23a, no UI).
//! - pages (WS-23b) live in `web` once they exist.

pub mod engine;
pub mod web;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    web::routes()
}

/// The routes that must stay outside the sign-in layer (the bills calendar feed).
pub fn public_routes() -> axum::Router<AppState> {
    web::public_routes()
}

pub fn register_jobs(registry: &mut kernel::jobs::Registry) {
    engine::jobs::register(registry);
}

pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    engine::jobs::register_hooks(hooks);
}
