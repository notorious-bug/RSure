//! WS-31 Phase B: Interactive Brokers through the Flex Web Service. See
//! `rsure/plan/workstreams/WS-31-interactive-brokers.md` for the scope and the Sure files ported.
//!
//! - [`flex`](crate::flex): `Provider::IbkrFlex`, the HTTP client for `SendRequest` and `GetStatement`
//! - [`report_parser`](crate::report_parser) and [`data_helpers`](crate::data_helpers): reading a Flex statement
//! - [`models`](crate::models): `IbkrItem`, `IbkrAccount`, account creation and unlinking
//! - [`importer`](crate::importer): `IbkrItem::Importer`, the latest statement and the history walk
//! - [`processor`](crate::processor), [`holdings_processor`](crate::holdings_processor),
//!   [`activities_processor`](crate::activities_processor) and
//!   [`historical_balances_sync`](crate::historical_balances_sync): writing a statement onto an account
//! - [`syncer`](crate::syncer): `IbkrItem::Syncer`, the job and the daily cron entry
//! - [`web`](crate::web): the `/ibkr_items` routes, the Providers panel and the connection card

pub mod activities_processor;
pub mod data_helpers;
pub mod flex;
pub mod historical_balances_sync;
pub mod holdings_processor;
pub mod importer;
pub mod models;
pub mod processor;
pub mod report_parser;
pub mod syncer;
pub mod web;

use kernel::AppState;

pub fn routes() -> axum::Router<AppState> {
    web::routes()
}

pub fn register_jobs(registry: &mut kernel::jobs::Registry) {
    syncer::register_jobs(registry);
}

pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    hooks.add_provider_item(
        syncer::KIND,
        |state, family_id| async move { syncer::syncable_ids(&state, family_id).await },
        |state, request| async move { syncer::perform_sync(&state, request).await },
    );
    hooks.add_balance_override(|state, request| async move {
        syncer::apply_balance_override(&state, request).await
    });
    hooks.add_provider_cards(web::provider_cards);
}
