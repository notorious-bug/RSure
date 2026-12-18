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

/// `register_hooks` with the chart card reading its payload from `source`.
pub fn register_hooks_with(
    hooks: &mut kernel::hooks::Hooks,
    source: std::sync::Arc<dyn chart::PayloadSource>,
) {
    tabs::register(hooks);
    chart::register_with(hooks, source);
}
