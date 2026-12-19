//! WS-31 Phase A: the plumbing every provider sync shares. Built only as far as Interactive
//! Brokers needs it, so the next provider extends it rather than replacing it.
//!
//! - [`debug_log`](crate::debug_log): `DebugLogEntry.capture`
//! - [`encrypted`](crate::encrypted): Rails-encrypted provider columns (credentials and raw payloads)
//! - [`account_provider`](crate::account_provider): linking provider accounts to accounts, and unlinking them
//! - [`sync_stats`](crate::sync_stats): `SyncStats::Collector`, the figures a provider sync records on its sync row
//! - [`import_adapter`](crate::import_adapter): `Account::ProviderImportAdapter`

pub mod account_provider;
pub use kernel::debug_log;
pub mod encrypted;
pub mod import_adapter;
pub mod sync_stats;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
}

pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}

pub fn register_hooks(_hooks: &mut kernel::hooks::Hooks) {}
