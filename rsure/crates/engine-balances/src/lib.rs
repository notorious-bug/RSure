//! WS-12: balance engine and account sync. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.

pub mod balance_sheet;
pub mod cache;
pub mod calc;
pub mod chart;
mod chart_sql;
pub mod chartable;
pub mod controller;
pub mod diagnostics;
pub mod facts;
pub mod materializer;
pub mod net_worth;
pub mod normalizer;
pub mod parity;
pub mod scheduled;
pub mod sql;
pub mod syncer;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    controller::routes()
}

/// Registers the `sync_account`, `sync_family`, `sync_all`, `sync_cleaner` and
/// `entry_scheduled_sync` jobs, and the hourly cleaner.
pub fn register_jobs(registry: &mut kernel::jobs::Registry) {
    syncer::register_jobs(registry);
}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
