//! `RecurringTransactionsController` and its views (WS-23b): the settings page, the add and edit
//! dialogs, the picker, and the status, pause, confirm, dismiss and identify actions.
//!
//! The feature guard (`RecurringFeatureGuardable`) runs in `controller::ensure_recurring_enabled` on
//! the actions Sure guards with it.

mod controller;
mod dialogs;
mod form;
mod helper;
mod http;
pub(crate) mod service;
pub(crate) mod views;

pub(crate) use controller::{clock_for, internal, not_found};
pub(crate) use http::{back_or, redirect};

use axum::Router;
use axum::routing::{get, patch, post};
use kernel::AppState;

/// The recurring-transactions routes, as Sure's `resources :recurring_transactions` and its
/// collection and member routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/recurring_transactions",
            get(controller::index).post(dialogs::create),
        )
        .route("/recurring_transactions/new", get(dialogs::new))
        .route(
            "/recurring_transactions/identify",
            post(controller::identify),
        )
        .route("/recurring_transactions/cleanup", post(controller::cleanup))
        .route(
            "/recurring_transactions/update_settings",
            patch(controller::update_settings),
        )
        .route("/recurring_transactions/{id}/edit", get(dialogs::edit))
        .route(
            "/recurring_transactions/{id}",
            patch(dialogs::update)
                .put(dialogs::update)
                .delete(controller::destroy),
        )
        .route(
            "/recurring_transactions/{id}/toggle_status",
            post(controller::toggle_status),
        )
        .route(
            "/recurring_transactions/{id}/confirm",
            post(controller::confirm),
        )
        .route(
            "/recurring_transactions/{id}/dismiss",
            post(controller::dismiss),
        )
}
