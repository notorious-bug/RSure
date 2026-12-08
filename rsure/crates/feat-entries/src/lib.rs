//! WS-11: transactions, valuations and the activity feed. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

pub mod form;
pub mod index;
pub mod service;

use axum::routing::get;
use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/transactions", get(index::index).post(form::create))
        .route("/transactions/new", get(form::new))
        .route(
            "/transactions/{id}",
            get(form::edit).patch(form::update).delete(form::destroy),
        )
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
