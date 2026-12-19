//! WS-14: transfers and transfer matching. See `rsure/plan/workstreams/` for the scope and the Sure files it ports.
//!
//! Layout (one module per Sure class):
//! - `model`: `Transfer` (kinds, validations, confirm, reject, destroy, investment contribution).
//! - `creator`, `reconciler`, `search`, `pending_match`: `Transfer::Creator`,
//!   `Transfer::InvestmentKindReconciler`, `Transfer::Search`, `Transfer::PendingMatch`.
//! - `candidates`, `auto_match`, `matcher`: `Family::AutoTransferMatchable`, `Transfer::Matcher`
//!   and the `AutoMatchTransfersJob`.

pub mod announce;
pub mod auto_match;
pub mod candidates;
pub mod creator;
mod exchange_rate;
pub mod helpers;
pub mod matcher;
mod matches;
pub mod model;
pub mod pending_match;
pub mod reconciler;
pub mod search;
pub mod transfer_match_partial;
mod transfers;

use kernel::AppState;
use uuid::Uuid;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .merge(transfers::routes())
        .merge(matches::routes())
        .merge(exchange_rate::routes())
}

pub fn register_jobs(registry: &mut kernel::jobs::Registry) {
    registry.register(
        auto_match::AUTO_MATCH_TRANSFERS_JOB,
        |state: AppState, args: serde_json::Value| async move {
            let family_id: Uuid = args
                .get("family_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("AutoMatchTransfersJob needs a family_id"))?
                .parse()?;
            auto_match::auto_match_transfers(
                &state.db,
                family_id,
                None,
                candidates::exchange_rate_tolerance(),
            )
            .await?;
            Ok(())
        },
    );
}

/// `Syncable` callbacks: Sure's family syncer matches the whole family after a sync, and its
/// account syncer matches only that account's pairs.
pub fn register_hooks(hooks: &mut kernel::hooks::Hooks) {
    hooks.on_account_synced(|state, event| async move {
        // A sync from a date on only changed entries from that date on, so matching only looks at
        // pairs from then; a full sync matches across the account's whole history.
        let window_start: Option<chrono::NaiveDate> =
            sqlx::query_scalar("SELECT window_start_date FROM syncs WHERE id = $1")
                .bind(event.sync_id)
                .fetch_optional(&state.db)
                .await?
                .flatten();
        auto_match::auto_match_transfers_from(
            &state.db,
            event.family_id,
            Some(event.account_id),
            window_start,
            candidates::exchange_rate_tolerance(),
        )
        .await?;
        Ok(())
    });
    hooks.on_family_synced(|state, event| async move {
        auto_match::auto_match_transfers(
            &state.db,
            event.family_id,
            None,
            candidates::exchange_rate_tolerance(),
        )
        .await?;
        Ok(())
    });
}
