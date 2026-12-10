//! WS-23b: the pages. One module per Sure controller; each exposes `routes()`.

pub mod allocations;
pub mod bills;
pub mod bills_feed;
pub mod mark_recurring;
pub mod occurrences;
pub mod recurring_transactions;

use axum::Router;
use kernel::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(recurring_transactions::routes())
        .merge(bills::routes())
        .merge(occurrences::routes())
        .merge(allocations::routes())
        .merge(mark_recurring::routes())
}

/// Routes that answer without a session: the calendar feed authenticates by its own token, so the
/// app mounts these outside the sign-in layer (Sure's `skip_authentication`).
pub fn public_routes() -> Router<AppState> {
    bills_feed::routes()
}
