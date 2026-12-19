//! Shared infrastructure every RSure crate builds on (WS-00).
//! The contracts are listed in `rsure/plan/CONVENTIONS.md` under "Kernel contracts".

pub mod auth;
pub mod backup;
pub mod config;
pub mod db;
pub mod debug_log;
pub mod encryption;
pub mod error;
pub mod events;
pub mod feature_flags;
pub mod fx;
mod health;
pub mod hooks;
pub mod i18n;
pub mod jobs;
pub mod localize;
pub mod mail;
pub mod models;
pub mod money;
pub mod name_sort_key;
pub mod period;
pub mod periodable;
pub mod policy;
pub mod pwa;
pub mod sync;
pub mod test_support;
pub mod uuid_format;

use std::sync::Arc;

pub use error::{AppError, Result};

/// State handed to every axum handler.
#[derive(Clone)]
pub struct AppState {
    pub db: db::Db,
    pub config: Arc<config::Config>,
    pub hooks: Arc<hooks::Hooks>,
    pub events: events::Events,
}

/// The kernel's own routes: `GET /up`, `GET /streams/{signed_stream}` and the PWA files.
pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/up", axum::routing::get(health::up))
        .route(
            "/streams/{signed_stream}",
            axum::routing::get(events::stream),
        )
        .merge(pwa::routes())
}
