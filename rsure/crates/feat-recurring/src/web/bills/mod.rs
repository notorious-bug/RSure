//! `BillsController` (WS-23b): the bills overview, the All bills list, the bill drawer, detection and
//! the calendar feed link. One module per view: `overview` (index), `all`, `drawer`, and `calendar`,
//! `history`, `paycheck` (the paycheck pages, ported separately). Shared partials live in
//! `partials`; the row model and the helper functions in `row` and `helper`.

pub mod all;
pub mod calendar;
pub mod calendar_chip;
pub mod controller;
pub mod data;
pub mod drawer;
pub mod helper;
pub mod history;
pub mod overview;
pub mod partials;
pub mod pay_period_marker;
pub mod paycheck;
pub mod paycheck_bridge;
pub mod paycheck_income;
pub mod paycheck_item;
pub mod paycheck_period;
pub mod row;

use std::sync::{Arc, RwLock};

use axum::Router;
use axum::routing::{get, post};
use chrono::NaiveDateTime;
use kernel::AppState;

/// Where the bills overview lives (`bills_path`).
pub const BILLS_PATH: &str = "/bills";

/// Sure's `travel_to` for tests: when a test layer installs one, the bills pages read their day from
/// it instead of the wall clock. Production never installs it, so the pages keep reading the clock.
#[derive(Debug, Clone, Default)]
pub struct ClockOverride(pub Arc<RwLock<Option<NaiveDateTime>>>);

/// The bills routes: `index`, `show` (the drawer), `detect` and `reset_feed_token`.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/bills", get(controller::index))
        .route("/bills/{id}", get(controller::show))
        // GET on a collection action falls through to `show` in Sure, which 404s on the action's name.
        .route(
            "/bills/detect",
            post(controller::detect).get(controller::not_a_bill),
        )
        .route(
            "/bills/reset_feed_token",
            post(controller::reset_feed_token).get(controller::not_a_bill),
        )
}
