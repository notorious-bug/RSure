//! WS-01: design system, layouts, assets and translation plumbing. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

pub mod assets;
pub mod context;
pub mod ds;
pub mod html;
pub mod i18n;
pub mod icons;
pub mod period_picker;
pub mod shared;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new().merge(assets::router())
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
