//! Sync orchestration: `Sync#perform`, `Account::Syncer`, `Family::Syncer` and the job handlers.
//!
//! A sync row goes pending -> syncing -> completed/failed/stale. An account sync materializes
//! the account's balances; a family sync starts a child sync per manual account. When every
//! child has finished the parent is finalized, and post-sync fires the kernel hooks
//! (`AccountSynced`, `FamilySynced`) that transfer matching and recurring bills listen to.

use anyhow::{Context, anyhow};
use chrono::{NaiveDate, NaiveDateTime, Utc};
use kernel::AppState;
use kernel::db::Db;
use kernel::hooks::{
    AccountSynced, BalanceOverrideRequest, FamilySynced, HoldingsRequest, ItemSyncRequest,
    ProviderItemKind, ProviderItemSyncer,
};
use kernel::jobs::{CronEntry, Registry};
use kernel::models::{Family, SyncRecord, SyncStatus};
use kernel::sync::{self, SYNC_ACCOUNT_JOB, SYNC_FAMILY_JOB, SYNC_PROVIDER_ITEM_JOB};
use uuid::Uuid;

use crate::cache::HoldingsSource;
use crate::calc::Strategy;
use crate::materializer::Materializer;

pub const SYNC_ALL_JOB: &str = "sync_all";
pub const SYNC_CLEANER_JOB: &str = "sync_cleaner";
pub const ENTRY_SCHEDULED_SYNC_JOB: &str = "entry_scheduled_sync";

fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

/// Registers the job handlers and the hourly cleaner.
pub fn register_jobs(registry: &mut Registry) {
    registry.register(SYNC_ACCOUNT_JOB, |state, args| async move {
        perform(&state, sync_id(&args)?).await
    });
    registry.register(SYNC_FAMILY_JOB, |state, args| async move {
        perform(&state, sync_id(&args)?).await
    });
    registry.register(SYNC_PROVIDER_ITEM_JOB, |state, args| async move {
        perform(&state, sync_id(&args)?).await
    });
    registry.register(
        SYNC_ALL_JOB,
        |state, _| async move { sync_all(&state).await },
    );
    registry.register(
        SYNC_CLEANER_JOB,
        |state, _| async move { clean(&state).await },
    );
    registry.register(ENTRY_SCHEDULED_SYNC_JOB, |state, args| async move {
        crate::scheduled::perform(&state, args).await
    });
    registry.cron(
        CronEntry::new("clean_syncs", "0 * * * *", SYNC_CLEANER_JOB)
            .expect("a valid cron expression"),
    );
}

fn sync_id(args: &serde_json::Value) -> anyhow::Result<Uuid> {
    args.get("sync_id")
        .and_then(serde_json::Value::as_str)
        .and_then(|text| Uuid::parse_str(text).ok())
        .context("a sync job needs a sync_id argument")
}

/// `SyncAllJob`: a sync of every family.
pub async fn sync_all(state: &AppState) -> anyhow::Result<()> {
    tracing::info!("Starting sync for all families");
    let families: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM families ORDER BY created_at, id")
        .fetch_all(&state.db)
        .await?;
    for family_id in families {
        if let Err(error) = sync::request_family(&state.db, family_id).await {
            tracing::error!("Failed to sync family {family_id}: {error}");
        }
    }
    tracing::info!("Completed sync for all families");
    Ok(())
}

/// `SyncCleanerJob`'s sweep of syncs: marks the ones unresolved for a day stale. Each goes
/// through the stale transition, which queues a requested full resync.
pub async fn clean(state: &AppState) -> anyhow::Result<()> {
    let cutoff = now() - kernel::models::STALE_AFTER;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM syncs WHERE status IN ('pending', 'syncing') AND created_at < $1 \
         ORDER BY created_at, id",
    )
    .bind(cutoff)
    .fetch_all(&state.db)
    .await?;
    for id in ids {
        if SyncRecord::mark_stale(&state.db, id, now()).await? {
            queue_full_resync(state, id).await;
        }
    }
    Ok(())
}

async fn load_family(db: &Db, family_id: Uuid) -> sqlx::Result<Option<Family>> {
    sqlx::query_as("SELECT * FROM families WHERE id = $1")
        .bind(family_id)
        .fetch_optional(db)
        .await
}

/// The family a sync belongs to: the syncable itself, or its account's or provider item's family.
async fn family_id_of(state: &AppState, sync: &SyncRecord) -> sqlx::Result<Option<Uuid>> {
    let (table, id_column) = match sync.syncable_type.as_str() {
        "Family" => ("families", "id"),
        "Account" => ("accounts", "family_id"),
        other => match state.hooks.provider_item(other) {
            Some(item) => (item.kind().table, "family_id"),
            None => return Ok(None),
        },
    };
    let sql = format!("SELECT {id_column} FROM {table} WHERE id = $1");
    sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql))
        .bind(sync.syncable_id)
        .fetch_optional(&state.db)
        .await
}

/// Whether the syncable was scheduled for deletion while its sync was queued. Accounts use their
/// `pending_deletion` status; a provider item its `scheduled_for_deletion` flag.
async fn is_scheduled_for_deletion(state: &AppState, sync: &SyncRecord) -> sqlx::Result<bool> {
    let db = &state.db;
    match sync.syncable_type.as_str() {
        "Account" => {
            let status: Option<String> =
                sqlx::query_scalar("SELECT status FROM accounts WHERE id = $1")
                    .bind(sync.syncable_id)
                    .fetch_one(db)
                    .await?;
            Ok(status.as_deref() == Some("pending_deletion"))
        }
        other => match state.hooks.provider_item(other) {
            Some(item) => {
                let sql = format!(
                    "SELECT coalesce(scheduled_for_deletion, false) FROM {} WHERE id = $1",
                    item.kind().table
                );
                sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(sql))
                    .bind(sync.syncable_id)
                    .fetch_one(db)
                    .await
            }
            None => Ok(false),
        },
    }
}

async fn touch_family(db: &Db, family_id: Uuid, column: &'static str) {
    let sql = format!("UPDATE families SET {column} = $2, updated_at = $2 WHERE id = $1");
    let result = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(family_id)
        .bind(now())
        .execute(db)
        .await;
    if let Err(error) = result {
        tracing::warn!("could not touch {column} of family {family_id}: {error}");
    }
}

/// `Sync#perform`, run by the `sync_account` and `sync_family` jobs.
pub async fn perform(state: &AppState, sync_id: Uuid) -> anyhow::Result<()> {
    perform_at(state, sync_id, Utc::now()).await
}

/// [`perform`] with an explicit clock: `at` decides the family's "today".
pub async fn perform_at(
    state: &AppState,
    sync_id: Uuid,
    at: chrono::DateTime<Utc>,
) -> anyhow::Result<()> {
    let db = &state.db;
    let Some(sync) = SyncRecord::find(db, sync_id).await? else {
        tracing::warn!("Sync {sync_id} no longer exists");
        return Ok(());
    };
    // A duplicate job, or a restart: only a pending sync starts.
    if sync.status != Some(SyncStatus::Pending) {
        tracing::warn!(
            "Sync {sync_id} is not in a valid state ({:?}) to start. Skipping sync.",
            sync.status
        );
        return Ok(());
    }

    let family_id = family_id_of(state, &sync).await?;
    // The syncable may have been deleted, or scheduled for deletion, while the job was queued.
    let unavailable = match family_id {
        None => Some("Syncable record was deleted"),
        Some(_) if is_scheduled_for_deletion(state, &sync).await? => {
            Some("Syncable record is scheduled for deletion")
        }
        Some(_) => None,
    };
    if let Some(reason) = unavailable {
        tracing::warn!("Sync {sync_id} - {reason}. Marking as failed.");
        SyncRecord::start(db, sync_id, now()).await?;
        SyncRecord::fail(db, sync_id, reason, now()).await?;
        return finalize_if_all_children_finalized(state, sync_id).await;
    }
    let family_id = family_id.expect("checked above");

    if let Some(family) = load_family(db, family_id).await? {
        // "Today" is the family's: scheduled entries and the current balance are judged by it.
        let today = family.local_date(at);
        if !SyncRecord::start(db, sync_id, now()).await? {
            return Ok(());
        }
        touch_family(db, family_id, "latest_sync_activity_at").await;

        let result = match sync.syncable_type.as_str() {
            "Account" => perform_account_sync(state, &sync, family_id, today).await,
            "Family" => perform_family_sync(state, &sync).await,
            other => match state.hooks.provider_item(other) {
                Some(item) => perform_item_sync(state, item, &sync, family_id, today).await,
                None => Err(anyhow!("unsupported syncable type {other}")),
            },
        };
        if let Err(error) = result {
            tracing::error!("Sync {sync_id} failed: {error:#}");
            let message = error.to_string();
            SyncRecord::fail(db, sync_id, &message, now()).await?;
            // The error text is kept even if the sync was marked stale meanwhile.
            sqlx::query("UPDATE syncs SET error = $2 WHERE id = $1")
                .bind(sync_id)
                .bind(&message)
                .execute(db)
                .await?;
        }
    }
    finalize_if_all_children_finalized(state, sync_id).await
}

/// `Account::Syncer#perform_sync`: materializes the account's balances. Accounts with a provider
/// are calculated backwards from the provider's balance, manual ones forwards from the opening
/// anchor.
async fn perform_account_sync(
    state: &AppState,
    sync: &SyncRecord,
    family_id: Uuid,
    today: NaiveDate,
) -> anyhow::Result<()> {
    let db = &state.db;
    let account_id = sync.syncable_id;
    let (accountable_type, cost_basis_method, linked): (Option<String>, String, bool) =
        sqlx::query_as(
            "SELECT a.accountable_type, a.cost_basis_method, \
               (EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id) \
                OR EXISTS (SELECT 1 FROM plaid_accounts pa WHERE pa.id = a.plaid_account_id) \
                OR EXISTS (SELECT 1 FROM simplefin_accounts sa WHERE sa.id = a.simplefin_account_id)) \
             FROM accounts a WHERE a.id = $1",
        )
        .bind(account_id)
        .fetch_one(db)
        .await?;

    // Only investment and crypto accounts keep lot books, so only their syncs record the method.
    if matches!(accountable_type.as_deref(), Some("Investment" | "Crypto")) {
        sqlx::query(
            "UPDATE syncs SET data = coalesce(data, '{}'::jsonb) || jsonb_build_object('cost_basis_method', $2::text), \
               updated_at = $3 WHERE id = $1",
        )
        .bind(sync.id)
        .bind(&cost_basis_method)
        .bind(now())
        .execute(db)
        .await?;
    }

    let strategy = if linked {
        Strategy::Reverse
    } else {
        Strategy::Forward
    };
    tracing::info!(
        "Processing balances ({})",
        if linked { "reverse" } else { "forward" }
    );

    // `Account::Syncer#import_market_data`: a supplemental fetch of the rates and prices this
    // account needs. The daily import has usually filled them already, and the sync has fallbacks
    // for missing ones, so a failure is logged and the sync carries on.
    if let Some(Err(error)) = state
        .hooks
        .import_market_data(
            state.clone(),
            kernel::hooks::MarketDataRequest {
                family_id,
                account_id,
            },
        )
        .await
    {
        tracing::error!("Error syncing market data for account {account_id}: {error:#}");
    }

    // The investment engine (WS-24), when registered, materializes the holdings first and supplies
    // their values; otherwise the holdings rows already in the database are read.
    let holdings = match state
        .hooks
        .materialize_holdings(
            state.clone(),
            HoldingsRequest {
                family_id,
                account_id,
                window_start: sync.window_start_date,
            },
        )
        .await
    {
        Some(values) => HoldingsSource::Provided(values?),
        None => HoldingsSource::Table,
    };

    Materializer::new(account_id, strategy, today)
        .window_start_date(sync.window_start_date)
        .holdings(holdings)
        .materialize_balances(db)
        .await?;

    // `Account::Syncer#apply_provider_balance_overrides`: a provider's own figures replace the
    // balances just materialized. A failing override is logged and the sync carries on.
    let errors = state
        .hooks
        .apply_balance_overrides(
            state,
            BalanceOverrideRequest {
                family_id,
                account_id,
                sync_id: sync.id,
                today,
            },
        )
        .await;
    for error in errors {
        tracing::error!(
            "Error applying provider balance overrides for account {account_id}: {error:#}"
        );
    }
    Ok(())
}

/// `<Item>::Syncer#perform_sync`: runs a provider item's sync through its registered performer.
async fn perform_item_sync(
    state: &AppState,
    item: &ProviderItemSyncer,
    sync: &SyncRecord,
    family_id: Uuid,
    today: NaiveDate,
) -> anyhow::Result<()> {
    item.perform(
        state,
        ItemSyncRequest {
            sync_id: sync.id,
            item_id: sync.syncable_id,
            family_id,
            today,
            window_start: sync.window_start_date,
            window_end: sync.window_end_date,
        },
    )
    .await
}

/// `Family::Syncer#perform_sync`: starts a child sync for every provider item and every manual
/// account, in that order.
async fn perform_family_sync(state: &AppState, sync: &SyncRecord) -> anyhow::Result<()> {
    let db = &state.db;
    let family_id = sync.syncable_id;
    for item in state.hooks.provider_items() {
        for item_id in item.syncable_ids(state, family_id).await? {
            // Cooperative cancellation: the flag is set from another process, so read it fresh.
            if cancel_requested(db, sync.id).await? {
                return Ok(());
            }
            sync_item_later(
                db,
                item.kind(),
                item_id,
                Some(sync.id),
                sync.window_start_date,
                sync.window_end_date,
            )
            .await?;
        }
    }
    let accounts: Vec<Uuid> = sqlx::query_scalar(
        "SELECT a.id FROM accounts a WHERE a.family_id = $1 \
           AND NOT EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id) \
           AND NOT EXISTS (SELECT 1 FROM plaid_accounts pa WHERE pa.id = a.plaid_account_id) \
           AND NOT EXISTS (SELECT 1 FROM simplefin_accounts sa WHERE sa.id = a.simplefin_account_id) \
         ORDER BY a.created_at, a.id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;
    for account_id in accounts {
        // Cooperative cancellation: the flag is set from another process, so read it fresh.
        if cancel_requested(db, sync.id).await? {
            break;
        }
        sync_later(
            db,
            account_id,
            Some(sync.id),
            sync.window_start_date,
            sync.window_end_date,
        )
        .await?;
    }
    Ok(())
}

async fn cancel_requested(db: &Db, sync_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT cancel_requested_at IS NOT NULL FROM syncs WHERE id = $1")
        .bind(sync_id)
        .fetch_one(db)
        .await
}

/// `Syncable#sync_later(parent_sync:, window_start_date:, window_end_date:)` for an account.
pub async fn sync_later(
    db: &Db,
    account_id: Uuid,
    parent: Option<Uuid>,
    window_start: Option<NaiveDate>,
    window_end: Option<NaiveDate>,
) -> sqlx::Result<kernel::sync::Requested> {
    let mut tx = db.begin().await?;
    let requested = sync::request_in(&mut tx, account_id, window_start, now()).await?;
    link_child(&mut tx, requested, parent, window_end).await?;
    tx.commit().await?;
    Ok(requested)
}

/// `Syncable#sync_later(parent_sync:, window_start_date:, window_end_date:)` for a provider item.
pub async fn sync_item_later(
    db: &Db,
    kind: ProviderItemKind,
    item_id: Uuid,
    parent: Option<Uuid>,
    window_start: Option<NaiveDate>,
    window_end: Option<NaiveDate>,
) -> sqlx::Result<kernel::sync::Requested> {
    let mut tx = db.begin().await?;
    let requested = sync::request_item_in(&mut tx, kind, item_id, window_start, now()).await?;
    link_child(&mut tx, requested, parent, window_end).await?;
    tx.commit().await?;
    Ok(requested)
}

/// Sets the window end of a newly created child sync, and its parent when it has none.
async fn link_child(
    tx: &mut sqlx::PgConnection,
    requested: kernel::sync::Requested,
    parent: Option<Uuid>,
    window_end: Option<NaiveDate>,
) -> sqlx::Result<()> {
    if requested.created && window_end.is_some() {
        sqlx::query("UPDATE syncs SET window_end_date = $2 WHERE id = $1")
            .bind(requested.sync_id)
            .bind(window_end)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(parent) = parent {
        // An existing sync adopts the parent only if it has none.
        sqlx::query(
            "UPDATE syncs SET parent_id = $2, updated_at = $3 WHERE id = $1 AND parent_id IS NULL",
        )
        .bind(requested.sync_id)
        .bind(parent)
        .bind(now())
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// `Sync#finalize_if_all_children_finalized`: finalizes the sync and then, on up the chain, its
/// parents. A sync with children still running is left for the last of them to finalize.
pub async fn finalize_if_all_children_finalized(
    state: &AppState,
    sync_id: Uuid,
) -> anyhow::Result<()> {
    let mut next = Some(sync_id);
    while let Some(id) = next {
        next = finalize(state, id).await?;
    }
    Ok(())
}

/// Finalizes one sync; returns the parent to finalize next, if the sync is finalized.
async fn finalize(state: &AppState, sync_id: Uuid) -> anyhow::Result<Option<Uuid>> {
    let db = &state.db;
    let mut tx = db.begin().await?;
    let Some(sync): Option<SyncRecord> =
        sqlx::query_as("SELECT * FROM syncs WHERE id = $1 FOR UPDATE")
            .bind(sync_id)
            .fetch_optional(&mut *tx)
            .await?
    else {
        return Ok(None);
    };
    let (running, failed): (bool, bool) = sqlx::query_as(
        "SELECT coalesce(bool_or(status IN ('pending', 'syncing')), false), \
                coalesce(bool_or(status = 'failed'), false) FROM syncs WHERE parent_id = $1",
    )
    .bind(sync_id)
    .fetch_one(&mut *tx)
    .await?;
    // A parent with children still running is finalized by the last child to finish.
    if running {
        return Ok(None);
    }

    let mut status = sync.status;
    let mut went_stale = false;
    if status == Some(SyncStatus::Syncing) {
        let at = now();
        let (target, stamp) = if sync.cancel_requested_at.is_some() {
            // Whatever the children completed keeps its data; the tree resolves to stale.
            ("stale", None)
        } else if failed {
            ("failed", Some("failed_at"))
        } else {
            ("completed", Some("completed_at"))
        };
        let sql = match stamp {
            Some(column) => format!(
                "UPDATE syncs SET status = '{target}', {column} = $2, updated_at = $2 WHERE id = $1"
            ),
            None => format!("UPDATE syncs SET status = '{target}', updated_at = $2 WHERE id = $1"),
        };
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(sync_id)
            .bind(at)
            .execute(&mut *tx)
            .await?;
        went_stale = target == "stale";
        status = SyncStatus::parse(target);
    }
    tx.commit().await?;

    if went_stale {
        queue_full_resync(state, sync_id).await;
    }
    if status == Some(SyncStatus::Completed)
        && let Ok(Some(family_id)) = family_id_of(state, &sync).await
    {
        touch_family(db, family_id, "latest_sync_completed_at").await;
    }
    // A sync marked stale while its job ran has been written off: no side effects for it.
    if status != Some(SyncStatus::Stale) {
        perform_post_sync(state, &sync).await;
    }
    Ok(sync.parent_id)
}

/// `Sync#perform_post_sync`: the syncable's post-sync work, then a requested full resync.
async fn perform_post_sync(state: &AppState, sync: &SyncRecord) {
    tracing::info!(
        "Performing post-sync for {} ({})",
        sync.syncable_type,
        sync.syncable_id
    );
    if let Err(error) = post_sync(state, sync).await {
        tracing::error!(
            "Error performing post-sync for {} ({}): {error:#}",
            sync.syncable_type,
            sync.syncable_id
        );
    }
    // A resync request outlives a post-sync failure.
    queue_full_resync(state, sync.id).await;
}

async fn post_sync(state: &AppState, sync: &SyncRecord) -> anyhow::Result<()> {
    let Some(family_id) = family_id_of(state, sync).await? else {
        return Ok(());
    };
    let errors = match sync.syncable_type.as_str() {
        "Account" => {
            state
                .hooks
                .fire_account_synced(
                    state,
                    AccountSynced {
                        family_id,
                        account_id: sync.syncable_id,
                        sync_id: sync.id,
                    },
                )
                .await
        }
        "Family" => {
            state
                .hooks
                .fire_family_synced(state, FamilySynced { family_id })
                .await
        }
        _ => Vec::new(),
    };
    for error in errors {
        tracing::error!("a sync hook failed: {error:#}");
    }
    broadcast_sync_complete(state, family_id).await;
    Ok(())
}

/// `Family#broadcast_sync_complete`: the registered stream renderers' output goes to every open
/// page of the family.
pub async fn broadcast_sync_complete(state: &AppState, family_id: Uuid) {
    let rendered = state
        .hooks
        .render_sync_complete_streams(state, kernel::hooks::FamilyContext { family_id })
        .await;
    let mut html = String::new();
    for part in rendered {
        match part {
            Ok(part) => html.push_str(&part),
            Err(error) => tracing::error!("a sync-complete stream failed to render: {error:#}"),
        }
    }
    if !html.is_empty() {
        state
            .events
            .publish(&kernel::events::family_stream(family_id), &html);
    }
}

/// A loan input can change while a sync runs, and the running sync cannot widen its own window,
/// so a requested full resync runs once this one is done.
pub async fn queue_full_resync(state: &AppState, sync_id: Uuid) {
    if let Err(error) = try_queue_full_resync(state, sync_id).await {
        tracing::error!("Error queueing full resync for sync {sync_id}: {error:#}");
    }
}

async fn try_queue_full_resync(state: &AppState, sync_id: Uuid) -> anyhow::Result<()> {
    let db = &state.db;
    // A fresh read sees a request the web process wrote after this sync loaded its row.
    let Some(sync) = SyncRecord::find(db, sync_id).await? else {
        return Ok(());
    };
    if !sync.full_resync_requested {
        return Ok(());
    }

    // Another partial sync can already be running: mark it instead of reusing it through
    // `sync_later`, which cannot widen a running window.
    let running: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM syncs WHERE syncable_type = $1 AND syncable_id = $2 AND status = 'syncing' \
           AND created_at > $3 AND cancel_requested_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(&sync.syncable_type)
    .bind(sync.syncable_id)
    .bind(now() - kernel::models::VISIBLE_FOR)
    .fetch_optional(db)
    .await?;
    if let Some(running) = running {
        sqlx::query("UPDATE syncs SET full_resync_requested = true, updated_at = $2 WHERE id = $1")
            .bind(running)
            .bind(now())
            .execute(db)
            .await?;
    } else if sync.syncable_type == "Family" {
        sync::request_family(db, sync.syncable_id).await?;
    } else {
        sync::request(db, sync.syncable_id, None).await?;
    }
    sqlx::query("UPDATE syncs SET full_resync_requested = false WHERE id = $1")
        .bind(sync_id)
        .execute(db)
        .await?;
    Ok(())
}

/// `Sync#request_cancel!`: cooperative cancellation of a sync tree. A pending sync resolves to
/// stale at once; a running one finishes honestly and resolves to stale when finalized. `false`
/// when the sync is already terminal.
pub async fn request_cancel(state: &AppState, sync_id: Uuid) -> anyhow::Result<bool> {
    let db = &state.db;
    let mut tx = db.begin().await?;
    let Some(sync): Option<SyncRecord> =
        sqlx::query_as("SELECT * FROM syncs WHERE id = $1 FOR UPDATE")
            .bind(sync_id)
            .fetch_optional(&mut *tx)
            .await?
    else {
        return Ok(false);
    };
    let at = now();
    match sync.status {
        Some(SyncStatus::Pending) => {
            // The job hasn't started: resolve now; the queued job no-ops.
            sqlx::query(
                "UPDATE syncs SET cancel_requested_at = $2, status = 'stale', updated_at = $2 WHERE id = $1",
            )
            .bind(sync_id)
            .bind(at)
            .execute(&mut *tx)
            .await?;
        }
        Some(SyncStatus::Syncing) => {
            sqlx::query("UPDATE syncs SET cancel_requested_at = $2, updated_at = $2 WHERE id = $1")
                .bind(sync_id)
                .bind(at)
                .execute(&mut *tx)
                .await?;
        }
        _ => return Ok(false),
    }
    tx.commit().await?;

    if sync.status == Some(SyncStatus::Pending) {
        queue_full_resync(state, sync_id).await;
    }
    // Both paths cascade: a pending sync that went terminal without its job ever running would
    // otherwise leave a waiting parent syncing until the daily sweep.
    cancel_pending_descendants(db, sync_id).await?;
    finalize_if_all_children_finalized(state, sync_id).await?;
    Ok(true)
}

async fn cancel_pending_descendants(db: &Db, sync_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "WITH RECURSIVE tree AS ( \
           SELECT id FROM syncs WHERE parent_id = $1 \
           UNION ALL SELECT s.id FROM syncs s JOIN tree t ON s.parent_id = t.id) \
         UPDATE syncs SET status = 'stale', updated_at = $2 \
         WHERE id IN (SELECT id FROM tree) AND status = 'pending'",
    )
    .bind(sync_id)
    .bind(now())
    .execute(db)
    .await?;
    Ok(())
}
