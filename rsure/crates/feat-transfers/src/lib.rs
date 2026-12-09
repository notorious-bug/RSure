//! WS-14: transfers and transfer matching. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.
//!
//! Layout (one module per Sure class):
//! - `model`: `Transfer` (kinds, validations, confirm, reject, destroy, investment contribution).
//! - `creator`, `reconciler`, `search`, `pending_match`: `Transfer::Creator`,
//!   `Transfer::InvestmentKindReconciler`, `Transfer::Search`, `Transfer::PendingMatch`.
//! - `candidates`, `auto_match`, `matcher`: `Family::AutoTransferMatchable`, `Transfer::Matcher`
//!   and the `AutoMatchTransfersJob`.

pub mod auto_match;
pub mod candidates;
pub mod creator;
pub mod matcher;
pub mod model;
pub mod pending_match;
pub mod reconciler;
pub mod search;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
