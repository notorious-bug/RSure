//! WS-01: design system, layouts, assets and translation plumbing. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

pub mod assets;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new().merge(assets::router())
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
