//! WS-24: investments: trades, holdings, cost basis and portfolio. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

use kernel::AppState;

pub mod engine;
pub mod holding;
pub mod investment;
pub mod portfolio;
pub mod restate;
pub mod security;
pub mod trade;
pub mod web;

pub fn routes() -> axum::Router<AppState> {
    web::routes()
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    web::hooks::register(hooks);
    hooks.set_holdings_materializer(|state, request| async move {
        let values = engine::materializer::materialize_account(
            &state.db,
            request.family_id,
            request.account_id,
            chrono::Utc::now(),
        )
        .await?;
        Ok(values)
    });
}
