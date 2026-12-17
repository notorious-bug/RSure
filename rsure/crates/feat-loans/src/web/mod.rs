//! The loan pages: the `/loans` form routes, the account page tabs and the payoff chart payload.

pub mod form;
pub mod loans;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    loans::routes()
}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
