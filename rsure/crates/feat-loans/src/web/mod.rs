//! The loan pages: the `/loans` form routes, the account page tabs and the payoff chart payload.

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
