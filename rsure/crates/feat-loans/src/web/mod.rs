//! The loan pages: the `/loans` form routes, the account page tabs and the payoff chart payload.

pub mod chart;
pub mod form;
pub mod loans;
pub mod tabs;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    loans::routes()
}

pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    tabs::register(hooks);
    chart::register(hooks);
}
