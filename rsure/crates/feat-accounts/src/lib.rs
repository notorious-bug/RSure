//! WS-10: accounts and the simple account types. See `rsure/plan/workstreams/WS-10-accounts.md`
//! for the scope and the Sure files it ports.

pub mod account_order;
pub mod accountable;
mod accounts;
pub use accounts::AccountSummary;
mod address;
mod balances;
mod bulk_reconcile;
mod cards;
mod chart;
pub mod credit_card_cycle;
pub mod credit_card_form;
pub mod credit_card_input;
pub mod credit_card_interest;
pub mod credit_card_overview;
pub mod credit_card_statement;
mod decimal_input;
mod deletion;
pub mod forms;
pub mod handlers;
mod health;
mod index;
mod linked_balance;
pub mod logo;
pub mod projection;
mod properties;
mod reconciliation;
pub mod return_to;
pub mod service;
mod show;
mod sidebar;
mod sparkline;
pub mod turbo;
mod update;

use axum::Router;
use axum::routing::{get, patch, post};
use kernel::AppState;

/// The persisted name of an account type's opening anchor (Sure's `Valuation`). WS-11 writes
/// anchors with the same names.
pub use address::{AddressParts, format_address};
pub use balances::{
    Account as BalanceAccount, Outcome as BalanceOutcome, Written as BalanceWritten,
    set_opening_balance,
};
/// The balance card a list links to (Sure's `accounts/_balance_card`).
pub use cards::{BalanceCard, balance_card};
/// Sure's `Account#history_start_date` for an account that is not provider-linked.
pub use chart::history_start_date;
pub use linked_balance::{
    ExplainedAnchor, LinkedOutcome, current_anchor_date, ensure_opening_anchor_precedes_entries,
    set_linked_current_balance,
};
pub use service::opening_anchor_name;
/// A loan's own columns, written inside the account edit's transaction under one lock.
pub use update::{AccountableOutcome, AccountableWrite};

/// The sidebar account list as it reads at a given instant (the layout's hook renders it at the
/// current time).
pub use sidebar::render_at as render_sidebar_at;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/accounts", get(index::index))
        .route("/accounts/new", get(index::new_account))
        .route("/accounts/{id}", get(show::show).delete(deletion::destroy))
        .route("/accounts/{id}/sparkline", get(sparkline::account))
        .route(
            "/accountable_sparklines/{accountable_type}",
            get(sparkline::accountable),
        )
        .route(
            "/accounts/{id}/toggle_exclude_from_reports",
            patch(handlers::toggle_exclude_from_reports),
        )
        .route(
            "/accounts/{id}/toggle_active",
            patch(handlers::toggle_active),
        )
        .route("/accounts/{id}/sync", post(handlers::sync))
        .route("/accounts/sync_all", post(handlers::sync_all))
        .route("/accounts/reorder", patch(handlers::reorder))
        .route(
            "/accounts/{id}/reconcile_all",
            patch(bulk_reconcile::reconcile_all),
        )
        .route("/accounts/{id}/set_default", patch(handlers::set_default))
        .route(
            "/accounts/{id}/remove_default",
            patch(handlers::remove_default),
        )
        .route("/depositories/new", get(handlers::new_depository))
        .route("/depositories", post(handlers::create_depository))
        .route("/depositories/{id}/edit", get(handlers::edit_depository))
        .route("/depositories/{id}", patch(handlers::update_depository))
        .route("/credit_cards/new", get(handlers::new_credit_card))
        .route("/credit_cards", post(handlers::create_credit_card))
        .route("/credit_cards/{id}/edit", get(handlers::edit_credit_card))
        .route("/credit_cards/{id}", patch(handlers::update_credit_card))
        .route("/vehicles/new", get(handlers::new_vehicle))
        .route("/vehicles", post(handlers::create_vehicle))
        .route("/vehicles/{id}/edit", get(handlers::edit_vehicle))
        .route("/vehicles/{id}", patch(handlers::update_vehicle))
        .route("/other_assets/new", get(handlers::new_other_asset))
        .route("/other_assets", post(handlers::create_other_asset))
        .route("/other_assets/{id}/edit", get(handlers::edit_other_asset))
        .route("/other_assets/{id}", patch(handlers::update_other_asset))
        .route("/other_liabilities/new", get(handlers::new_other_liability))
        .route("/other_liabilities", post(handlers::create_other_liability))
        .route(
            "/other_liabilities/{id}/edit",
            get(handlers::edit_other_liability),
        )
        .route(
            "/other_liabilities/{id}",
            patch(handlers::update_other_liability),
        )
        .route("/properties/new", get(properties::new_property))
        .route("/properties", post(properties::create_property))
        .route("/properties/{id}/edit", get(properties::edit_property))
        .route("/properties/{id}", patch(properties::update_property))
        .route(
            "/properties/{id}/balances",
            get(properties::balances).patch(properties::update_balances),
        )
        .route(
            "/properties/{id}/address",
            get(properties::address).patch(properties::update_address),
        )
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    hooks.set_sidebar_accounts(sidebar::render);
    credit_card_overview::register(hooks);
}
