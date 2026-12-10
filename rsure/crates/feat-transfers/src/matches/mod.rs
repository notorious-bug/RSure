//! `TransferMatchesController`, `AutoMatchesController` and their views (task D).
//!
//! Routes take the entry id as `transaction_id`, as Sure's `set_entry` does (`accessible_entries.find`).

mod auto_matches;
mod http;
mod transfer_match;
mod views;

use axum::Router;
use axum::routing::{get, patch, post};
use kernel::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/transactions/{transaction_id}/transfer_match/new",
            get(transfer_match::new),
        )
        .route(
            "/transactions/{transaction_id}/transfer_match",
            post(transfer_match::create).delete(transfer_match::destroy),
        )
        .route("/auto_matches", get(auto_matches::index))
        .route(
            "/auto_matches/update_settings",
            patch(auto_matches::update_settings),
        )
        .route(
            "/auto_matches/bulk_update",
            patch(auto_matches::bulk_update),
        )
}
