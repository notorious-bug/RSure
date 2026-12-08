//! WS-11: transactions, valuations and the activity feed. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

pub mod activity;
pub mod bulk;
pub mod form;
pub mod index;
pub mod service;
pub mod valuation;

use axum::routing::{get, post};
use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/valuations/new", get(valuation::new))
        .route("/valuations", post(valuation::create))
        .route(
            "/valuations/{id}",
            get(valuation::show)
                .patch(valuation::update)
                .delete(valuation::destroy),
        )
        .route("/transactions", get(index::index).post(form::create))
        .route("/transactions/new", get(form::new))
        .route("/transactions/bulk_update", post(bulk::update))
        .route("/transactions/bulk_deletion", post(bulk::destroy))
        .route(
            "/transactions/{id}",
            get(form::edit).patch(form::update).delete(form::destroy),
        )
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    activity::register(hooks);
}
