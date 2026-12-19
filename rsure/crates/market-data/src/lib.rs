//! WS-30: market data. Exchange rates and security prices are fetched from keyless providers
//! (Frankfurter, Yahoo Finance), stored in Sure's tables, and kept current by a daily job, so
//! investment and foreign-currency accounts stay up to date without manual entry.
//!
//! - [`provider`]: the provider interfaces, errors and the registry
//! - [`http`]: the outbound HTTP client (timeouts, retries, pacing), shared with WS-31
//! - [`cache`]: the in-process stand-in for `Rails.cache`
//! - [`providers`]: Frankfurter and Yahoo Finance
//! - [`exchange_rates`]: `ExchangeRate::Importer`, `UsdCross`, `BalanceRefresh`, `find_or_fetch_rate`
//! - [`prices`]: `Security::Price::ImportWindows`, `Importer`, `Security::Provided`, `HealthChecker`
//! - [`resolver`], [`search`]: `Security::Resolver` and `Security.search_provider`
//! - [`importer`]: `MarketDataImporter`, `Account::MarketDataImporter`, `Family::MarketDataRefresher`
//! - [`scheduler`], [`jobs`]: `MarketDataScheduler` and the jobs
//! - [`web`]: the Hosting settings page (market data and sync parts)

pub mod cache;
pub mod exchange_rates;
pub mod http;
pub mod importer;
pub mod jobs;
pub mod prices;
pub mod provider;
pub mod providers;
pub mod resolver;
pub mod scheduler;
pub mod search;
pub mod securities_merger;
pub mod web;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    web::routes()
}

pub fn register_jobs(registry: &mut kernel::jobs::Registry) {
    jobs::register(registry);
}

pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    jobs::register_hooks(hooks);
}
