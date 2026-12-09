//! WS-13: categories, tags and merchants. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

pub mod badges;
mod categories;
mod http;
mod merchants;
pub mod models;
pub mod pickers;
mod tags;
mod views_support;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .merge(categories::routes())
        .merge(tags::routes())
        .merge(merchants::routes())
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
