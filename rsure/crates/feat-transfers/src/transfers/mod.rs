//! `TransfersController` and its views (task C).

mod controller;
mod http;
mod service;
mod views;

use axum::Router;
use axum::routing::{get, patch, post};
use kernel::AppState;

/// The transfers routes, mounted by `feat_transfers::routes()`.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/transfers", post(controller::create))
        .route("/transfers/new", get(controller::new))
        .route(
            "/transfers/{id}",
            get(controller::show)
                .patch(controller::update)
                .delete(controller::destroy),
        )
        .route("/transfers/{id}/tags", patch(controller::update_tags))
}
