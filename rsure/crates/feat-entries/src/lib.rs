//! WS-11: transactions, valuations and the activity feed. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

pub mod account_search;
pub mod activity;
pub mod bulk;
pub mod form;
pub mod index;
pub mod per_page;
pub mod service;
mod suggestions;
mod tags;
pub mod valuation;

use axum::routing::{delete, get, post};
use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .route(
            "/accounts/{id}/activity_filters",
            get(account_search::activity_filters_frame),
        )
        .route(
            "/accounts/{id}/clear_filter",
            delete(account_search::clear_filter),
        )
        .route("/valuations/new", get(valuation::new))
        .route("/valuations", post(valuation::create))
        .route(
            "/valuations/confirm_create",
            post(valuation::confirm_create),
        )
        .route(
            "/valuations/{id}/confirm_update",
            post(valuation::confirm_update),
        )
        .route(
            "/valuations/{id}",
            get(valuation::show)
                .patch(valuation::update)
                .delete(valuation::destroy),
        )
        .route("/transactions", get(index::index).post(form::create))
        .route("/transactions/clear_filter", delete(index::clear_filter))
        .route("/transactions/filters", get(index::filter_menu))
        .route("/transactions/merchant_filter", get(index::merchant_filter))
        .route("/transactions/name_suggestions", get(suggestions::index))
        .route("/transactions/new", get(form::new))
        .route("/transactions/bulk_update", post(bulk::update))
        .route("/transactions/bulk_update/new", get(bulk::new))
        .route("/transactions/bulk_deletion", post(bulk::destroy))
        .route(
            "/transactions/{id}/tags",
            axum::routing::patch(tags::update),
        )
        .route(
            "/transactions/{id}",
            get(form::edit).patch(form::update).delete(form::destroy),
        )
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    activity::register(hooks);
}
