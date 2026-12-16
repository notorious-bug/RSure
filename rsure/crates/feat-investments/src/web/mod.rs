//! The HTTP layer: one module per Sure controller.

use axum::Router;
use kernel::AppState;

pub mod holdings;
pub mod hooks;
pub mod investments;
pub mod lots;
pub mod portfolios;
pub mod securities;
pub mod trade_rows;
pub mod trades;

pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(investments::routes())
        .merge(trades::routes())
        .merge(holdings::routes())
        .merge(lots::routes())
        .merge(securities::routes())
        .merge(portfolios::routes())
}
