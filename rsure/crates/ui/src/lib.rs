//! WS-01: design system, layouts, assets and translation plumbing. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

pub mod assets;
pub mod combobox;
pub mod context;
pub mod design;
pub mod ds;
pub mod exchange_rate_notes;
pub mod forms;
pub mod helpers;
pub mod holding_value;
pub mod html;
pub mod i18n;
pub mod icons;
pub mod languages;
pub mod layouts;
pub mod money_field;
pub mod pagination;
pub mod partials;
pub mod period_picker;
pub mod shared;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .merge(assets::router())
        .merge(design::router())
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    // `Family::SyncCompleteEvent`: a finished sync replaces the (empty) sync toast.
    hooks.add_sync_complete_stream(|_state, _context| async {
        Ok(format!(
            "<turbo-stream action=\"replace\" target=\"sync-toast\"><template>{}</template></turbo-stream>",
            layouts::parts::sync_toast().0
        ))
    });
}
