//! Port of `IbkrItem::Syncer` (`app/models/ibkr_item/syncer.rb`) and the item methods it calls, and
//! of `IbkrAccount`'s balance override (`Account::Syncer#apply_provider_balance_overrides`).
//!
//! One item sync checks the credentials, imports the latest statement and the history window,
//! records the setup and processing stats, processes each linked account and schedules their balance
//! syncs under this one. Credential errors mark the item `requires_update`; every failure is recorded
//! in the sync's health stats and then returned, so the sync engine marks it failed.
//!
//! The statement source is a parameter of [`perform_sync_with`], so tests can script IBKR's answers
//! while [`perform_sync`], the registered hook, uses the Flex client built from the item's credentials.

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use kernel::AppState;
use kernel::db::Db;
use kernel::hooks::{BalanceOverrideRequest, ItemSyncRequest, ProviderItemKind};
use kernel::models::{Account, AccountStatus};
use kernel::sync;
use provider_core::account_provider;
use provider_core::encrypted::EncryptedJson;
use provider_core::sync_stats::{
    self, HoldingsCount, IgnoreState, LinkState, ProviderAccountSetup, RateLimit, SyncError,
    SyncWindow,
};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::flex::{FlexClient, FlexError, StatementSource};
use crate::historical_balances_sync;
use crate::importer::{Clock, ImportError, Importer, ProcessorActivities};
use crate::models::account as ibkr_account_model;
use crate::models::item as item_model;
use crate::models::{IbkrAccount, IbkrItem, ItemStatus, PROVIDER_TYPE, SOURCE};
use crate::processor;

/// The provider item type the sync engine runs for IBKR connections.
pub const KIND: ProviderItemKind = ProviderItemKind {
    syncable_type: "IbkrItem",
    table: "ibkr_items",
};

/// The message of the credentials check, as Sure raises it.
const MISSING_CREDENTIALS: &str = "IBKR credentials are missing.";
/// `syncs.sync_stats` categories of the health stats' errors.
const AUTH_ERROR: &str = "auth_error";
const SYNC_ERROR: &str = "sync_error";

/// The clock an item sync reads: the instant from the system clock, and the family's calendar day
/// from the sync request, which the engine computed in the family's time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FamilyClock {
    today: NaiveDate,
}

impl FamilyClock {
    pub fn new(today: NaiveDate) -> Self {
        Self { today }
    }
}

impl Clock for FamilyClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }

    fn today(&self) -> NaiveDate {
        self.today
    }
}

/// `IbkrItem.syncable` for a family, which the family sync starts a child sync for: active items
/// whose query id and token are both present.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn syncable_ids(state: &AppState, family_id: Uuid) -> anyhow::Result<Vec<Uuid>> {
    let mut conn = state.db.acquire().await?;
    let items = item_model::active(&mut conn, family_id).await?;
    Ok(items
        .iter()
        .filter(|item| item.credentials_configured())
        .map(|item| item.id)
        .collect())
}

/// Runs one IBKR item sync with the Flex client for the item's credentials.
///
/// # Errors
///
/// Returns the error that ended the sync: missing or refused credentials, a failed download or
/// parse, or a database failure. The sync's health stats record it first.
pub async fn perform_sync(state: &AppState, request: ItemSyncRequest) -> anyhow::Result<()> {
    perform_sync_with(state, request, flex_client_for).await
}

/// [`perform_sync`] with the statement source built from the item by `source_for`.
///
/// # Errors
///
/// As [`perform_sync`]. A credentials error (`FlexError::Authentication` or `Configuration`) also
/// marks the item `requires_update`.
pub async fn perform_sync_with<S, M>(
    state: &AppState,
    request: ItemSyncRequest,
    source_for: M,
) -> anyhow::Result<()>
where
    S: StatementSource,
    M: FnOnce(&IbkrItem) -> Result<S, FlexError> + Send,
{
    let db = &state.db;
    let now = Utc::now().naive_utc();
    let item = {
        let mut conn = db.acquire().await?;
        item_model::find(&mut conn, request.family_id, request.item_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("the IBKR connection was not found in this family"))?
    };

    match sync_item(db, &request, &item, source_for, now).await {
        Ok(()) => {
            let mut conn = db.acquire().await?;
            sync_stats::collect_health_stats(
                &mut conn,
                request.sync_id,
                now,
                &[],
                RateLimit::NotLimited,
            )
            .await;
            Ok(())
        }
        Err(error) => {
            let category = if is_credentials_error(&error) {
                let mut conn = db.acquire().await?;
                item_model::set_status(&mut conn, item.id, ItemStatus::RequiresUpdate, now).await?;
                AUTH_ERROR
            } else {
                SYNC_ERROR
            };
            let mut conn = db.acquire().await?;
            sync_stats::collect_health_stats(
                &mut conn,
                request.sync_id,
                now,
                &[SyncError {
                    message: error.to_string(),
                    category: category.to_string(),
                }],
                RateLimit::NotLimited,
            )
            .await;
            Err(error)
        }
    }
}

/// The Flex client for an item's credentials (`IbkrItem::Provided#ibkr_provider`).
fn flex_client_for(item: &IbkrItem) -> Result<FlexClient, FlexError> {
    let credentials = item
        .credentials()
        .ok_or_else(|| FlexError::Configuration(MISSING_CREDENTIALS.into()))?;
    FlexClient::new(credentials.query_id.as_str(), credentials.token.as_str())
}

/// The sync's steps, in Sure's order. An error leaves the stats to the caller.
async fn sync_item<S, M>(
    db: &Db,
    request: &ItemSyncRequest,
    item: &IbkrItem,
    source_for: M,
    now: NaiveDateTime,
) -> anyhow::Result<()>
where
    S: StatementSource,
    M: FnOnce(&IbkrItem) -> Result<S, FlexError>,
{
    if !item.credentials_configured() {
        return Err(FlexError::Configuration(MISSING_CREDENTIALS.into()).into());
    }

    let source = source_for(item)?;
    let clock = FamilyClock::new(request.today);
    Importer::new(db, item, &source, &ProcessorActivities, &clock)
        .import()
        .await?;

    let mut conn = db.acquire().await?;
    let ibkr_accounts = ibkr_accounts_of(&mut conn, item.id).await?;
    let mut linked: Vec<(IbkrAccount, Account)> = Vec::new();
    let mut setup = Vec::with_capacity(ibkr_accounts.len());
    for ibkr_account in &ibkr_accounts {
        let current = ibkr_account_model::current_account(&mut conn, ibkr_account.id).await?;
        setup.push(ProviderAccountSetup {
            link: if current.is_some() {
                LinkState::Linked
            } else {
                LinkState::Unlinked
            },
            ignore: IgnoreState::NotIgnored,
        });
        if let Some(account) = current {
            linked.push((ibkr_account.clone(), account));
        }
    }
    sync_stats::collect_setup_stats(&mut conn, request.sync_id, now, &setup).await;

    let unlinked = setup.len() - linked.len();
    sqlx::query("UPDATE ibkr_items SET pending_account_setup = $2, updated_at = $3 WHERE id = $1")
        .bind(item.id)
        .bind(unlinked > 0)
        .bind(now)
        .execute(&mut *conn)
        .await?;

    let visible: Vec<Uuid> = linked
        .iter()
        .filter(|(_, account)| is_visible(account))
        .map(|(_, account)| account.id)
        .collect();
    if visible.is_empty() {
        drop(conn);
        return Ok(());
    }
    drop(conn);

    process_accounts(db, item.id, &linked, now).await;
    schedule_account_syncs(
        db,
        item.id,
        request.sync_id,
        request.window_start,
        request.window_end,
        now,
    )
    .await?;

    let mut conn = db.acquire().await?;
    sync_stats::collect_transaction_stats(
        &mut conn,
        request.sync_id,
        now,
        &visible,
        SOURCE,
        SyncWindow::default(),
    )
    .await?;
    sync_stats::collect_trades_stats(
        &mut conn,
        request.sync_id,
        now,
        &visible,
        SOURCE,
        SyncWindow::default(),
    )
    .await?;
    let holdings = holdings_count(&ibkr_accounts);
    sync_stats::collect_holdings_stats(
        &mut conn,
        request.sync_id,
        now,
        holdings,
        HoldingsCount::Processed,
    )
    .await;
    Ok(())
}

/// Processes each linked account onto its RSure account. A failure is logged and the next account
/// goes on, as `IbkrItem#process_accounts` does.
async fn process_accounts(
    db: &Db,
    item_id: Uuid,
    linked: &[(IbkrAccount, Account)],
    now: NaiveDateTime,
) {
    for (ibkr_account, account) in linked {
        if is_closed(account) {
            continue;
        }
        if let Err(error) = processor::process(db, ibkr_account, account, now).await {
            tracing::error!(
                "IbkrItem {item_id} - Failed to process account {}: {error:#}",
                ibkr_account.id
            );
        }
    }
}

/// `IbkrItem#schedule_account_syncs`: requests a balance sync of each open account of the item,
/// under `parent_sync`, with the same window (`Syncable#sync_later`). Runs in one transaction, so a
/// failure leaves none of them scheduled.
async fn schedule_account_syncs(
    db: &Db,
    item_id: Uuid,
    parent_sync: Uuid,
    window_start: Option<NaiveDate>,
    window_end: Option<NaiveDate>,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    let accounts = {
        let mut conn = db.acquire().await?;
        item_model::accounts(&mut conn, item_id).await?
    };

    let mut tx = db.begin().await?;
    for account in accounts.iter().filter(|account| !is_closed(account)) {
        let requested = sync::request_in(&mut tx, account.id, window_start, now).await?;
        if requested.created && window_end.is_some() {
            sqlx::query("UPDATE syncs SET window_end_date = $2 WHERE id = $1")
                .bind(requested.sync_id)
                .bind(window_end)
                .execute(&mut *tx)
                .await?;
        }
        // An existing sync adopts the parent only if it has none.
        sqlx::query(
            "UPDATE syncs SET parent_id = $2, updated_at = $3 WHERE id = $1 AND parent_id IS NULL",
        )
        .bind(requested.sync_id)
        .bind(parent_sync)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// `Account::Syncer#apply_provider_balance_overrides`: for an account linked to an IBKR account,
/// overwrites its balances with IBKR's equity summary. Other accounts are left alone.
///
/// # Errors
///
/// Returns the failure of the historical sync or of a lookup. The engine logs it.
pub async fn apply_balance_override(
    state: &AppState,
    request: BalanceOverrideRequest,
) -> anyhow::Result<()> {
    let db = &state.db;
    let mut conn = db.acquire().await?;
    let Some(link) =
        account_provider::find_for_account(&mut conn, request.account_id, PROVIDER_TYPE).await?
    else {
        return Ok(());
    };
    let Some(ibkr_account) =
        ibkr_account_model::find(&mut conn, request.family_id, link.provider_id).await?
    else {
        return Ok(());
    };
    let account: Option<Account> =
        sqlx::query_as("SELECT * FROM accounts WHERE id = $1 AND family_id = $2")
            .bind(request.account_id)
            .bind(request.family_id)
            .fetch_optional(&mut *conn)
            .await?;
    drop(conn);
    let Some(account) = account else {
        return Ok(());
    };

    historical_balances_sync::sync(db, &ibkr_account, &account, Utc::now().naive_utc()).await
}

/// Every IBKR account of an item, in creation order.
async fn ibkr_accounts_of(
    conn: &mut PgConnection,
    item_id: Uuid,
) -> sqlx::Result<Vec<IbkrAccount>> {
    sqlx::query_as("SELECT * FROM ibkr_accounts WHERE ibkr_item_id = $1 ORDER BY created_at, id")
        .bind(item_id)
        .fetch_all(conn)
        .await
}

/// The holdings the item's statements carry, over every IBKR account (`count_holdings`).
fn holdings_count(ibkr_accounts: &[IbkrAccount]) -> i64 {
    ibkr_accounts
        .iter()
        .map(|account| {
            account
                .raw_holdings_payload
                .as_ref()
                .map(EncryptedJson::from_column)
                .and_then(|payload| payload.as_array().map(Vec::len))
                .unwrap_or(0) as i64
        })
        .sum()
}

/// Whether the account is shown and synced: draft or active.
fn is_visible(account: &Account) -> bool {
    account
        .status
        .is_some_and(|status| AccountStatus::VISIBLE.contains(&status))
}

/// Whether the account is being deleted or disabled, which the item's processing skips.
fn is_closed(account: &Account) -> bool {
    matches!(
        account.status,
        Some(AccountStatus::PendingDeletion | AccountStatus::Disabled)
    )
}

/// Whether `error` is one IBKR refused the credentials for, or the query's configuration.
fn is_credentials_error(error: &anyhow::Error) -> bool {
    if let Some(flex) = error.downcast_ref::<FlexError>() {
        return flex.credentials_error();
    }
    matches!(
        error.downcast_ref::<ImportError>(),
        Some(ImportError::Flex(flex)) if flex.credentials_error()
    )
}

/// The job handlers and cron entries of IBKR syncs. The sync itself runs through the engine's
/// `sync_provider_item` job, so there is no handler here.
pub fn register_jobs(_registry: &mut kernel::jobs::Registry) {}
