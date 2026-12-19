//! Sure's `IbkrItem` (`app/models/ibkr_item.rb`) with its `Unlinking` and `Provided` concerns and
//! `Family::IbkrConnectable`: one connection's credentials, its status, its accounts and the sync
//! summary the connection card shows.
//!
//! Queries keep `family_id` where the item is found from a family, and take the item id otherwise.
//! Callers pass ids they have already loaded through a family-scoped query, as
//! `provider_core::account_provider` expects.
//!
//! Sure's `schedule_account_syncs` rescues each account's failure and carries on. A failed statement
//! aborts the Postgres transaction, so here an error from `kernel::sync::request_in` is returned and
//! the caller's transaction rolls back.

use chrono::{NaiveDate, NaiveDateTime};
use kernel::i18n::{t, t_with};
use kernel::models::{Account, AccountStatus};
use kernel::sync;
use provider_core::account_provider::{self, UnlinkMode, UnlinkResult};
use provider_core::encrypted::{DeterministicText, EncryptedJson, RandomText};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{IbkrAccount, IbkrItem, ItemStatus, PROVIDER_TYPE};

/// The name `Family::IbkrConnectable#create_ibkr_item!` gives an item when none is typed.
const DEFAULT_ITEM_NAME: &str = "Interactive Brokers";

/// Why an item could not be written. The messages are Rails' full messages for the same checks.
#[derive(Debug, thiserror::Error)]
pub enum ItemError {
    #[error("Name can't be blank")]
    NameBlank,
    #[error("Query can't be blank")]
    QueryIdBlank,
    #[error("Token can't be blank")]
    TokenBlank,
    #[error("the Interactive Brokers connection was not found in this family")]
    NotFound,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Input for [`create`]. Its `Debug` output hides the query id and token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewItem {
    pub name: String,
    pub query_id: DeterministicText,
    pub token: RandomText,
}

/// Input for [`update_credentials`]. A `None`, or text that is blank, keeps the stored value, as
/// Sure's `IbkrItemsController#update` does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CredentialsUpdate {
    pub name: Option<String>,
    pub query_id: Option<DeterministicText>,
    pub token: Option<RandomText>,
}

/// The credentials an item sends to the Flex service (`IbkrItem::Provided#ibkr_provider`).
#[derive(Debug, Clone, Copy)]
pub struct Credentials<'a> {
    pub query_id: &'a DeterministicText,
    pub token: &'a RandomText,
}

/// The sync `schedule_account_syncs` requested for one account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountSync {
    pub account_id: Uuid,
    pub sync_id: Uuid,
}

fn is_present(text: &str) -> bool {
    !text.trim().is_empty()
}

fn check_name(name: &str) -> Result<(), ItemError> {
    if is_present(name) {
        Ok(())
    } else {
        Err(ItemError::NameBlank)
    }
}

impl IbkrItem {
    /// `IbkrItem#credentials_configured?`: both the query id and the token are present.
    pub fn credentials_configured(&self) -> bool {
        self.query_id
            .as_ref()
            .is_some_and(|query_id| is_present(query_id.as_str()))
            && self
                .token
                .as_ref()
                .is_some_and(|token| is_present(token.as_str()))
    }

    /// The credentials to call the Flex service with, or `None` while they are not configured.
    /// Sure builds `Provider::IbkrFlex` from this; the client itself lives in the `flex` module.
    pub fn credentials(&self) -> Option<Credentials<'_>> {
        if !self.credentials_configured() {
            return None;
        }
        Some(Credentials {
            query_id: self.query_id.as_ref()?,
            token: self.token.as_ref()?,
        })
    }

    /// `IbkrItem#institution_display_name`.
    pub fn institution_display_name(&self) -> String {
        t("ibkr_items.defaults.name")
    }
}

/// Creates an item in `family_id`, as `IbkrItem.create!`. The query id and token are required.
///
/// # Errors
///
/// Returns [`ItemError::NameBlank`], [`ItemError::QueryIdBlank`] or [`ItemError::TokenBlank`] for a
/// blank field, and [`ItemError::Database`] when the insert fails.
pub async fn create(
    conn: &mut PgConnection,
    family_id: Uuid,
    input: NewItem,
    now: NaiveDateTime,
) -> Result<IbkrItem, ItemError> {
    check_name(&input.name)?;
    if !is_present(input.query_id.as_str()) {
        return Err(ItemError::QueryIdBlank);
    }
    if !is_present(input.token.as_str()) {
        return Err(ItemError::TokenBlank);
    }
    let item = sqlx::query_as(
        "INSERT INTO ibkr_items \
           (family_id, name, query_id, token, status, pending_account_setup, \
            scheduled_for_deletion, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, false, false, $6, $6) RETURNING *",
    )
    .bind(family_id)
    .bind(&input.name)
    .bind(&input.query_id)
    .bind(&input.token)
    .bind(ItemStatus::Good.as_str())
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    Ok(item)
}

/// The item of `family_id` with this id, if it belongs to the family.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn find(
    conn: &mut PgConnection,
    family_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<IbkrItem>> {
    sqlx::query_as("SELECT * FROM ibkr_items WHERE family_id = $1 AND id = $2")
        .bind(family_id)
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Items of `family_id` that are not flagged for deletion (`IbkrItem.active`).
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn active(conn: &mut PgConnection, family_id: Uuid) -> sqlx::Result<Vec<IbkrItem>> {
    sqlx::query_as(
        "SELECT * FROM ibkr_items \
         WHERE family_id = $1 AND scheduled_for_deletion = false ORDER BY created_at, id",
    )
    .bind(family_id)
    .fetch_all(&mut *conn)
    .await
}

/// Items of `family_id`, newest first (`IbkrItem.ordered`).
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn ordered(conn: &mut PgConnection, family_id: Uuid) -> sqlx::Result<Vec<IbkrItem>> {
    sqlx::query_as(
        "SELECT * FROM ibkr_items WHERE family_id = $1 ORDER BY created_at DESC, id DESC",
    )
    .bind(family_id)
    .fetch_all(&mut *conn)
    .await
}

/// Items across all families that the daily sync may run for (`IbkrItem.syncable`): not flagged
/// for deletion, with a query id and a token. The sync job is the only caller that is not scoped to
/// one family.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn syncable(conn: &mut PgConnection) -> sqlx::Result<Vec<IbkrItem>> {
    sqlx::query_as(
        "SELECT * FROM ibkr_items \
         WHERE scheduled_for_deletion = false \
           AND query_id IS NOT NULL AND query_id <> '' AND token IS NOT NULL \
         ORDER BY created_at, id",
    )
    .fetch_all(&mut *conn)
    .await
}

/// Items across all families whose last sync failed on credentials (`IbkrItem.needs_update`).
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn needs_update(conn: &mut PgConnection) -> sqlx::Result<Vec<IbkrItem>> {
    sqlx::query_as("SELECT * FROM ibkr_items WHERE status = $1 ORDER BY created_at, id")
        .bind(ItemStatus::RequiresUpdate.as_str())
        .fetch_all(&mut *conn)
        .await
}

/// Writes the credentials of an item and sets its status to good, as `IbkrItem#update` does from
/// the connection form. Blank or absent fields keep the stored value.
///
/// # Errors
///
/// Returns [`ItemError::NotFound`] when the item is not in `family_id`, [`ItemError::NameBlank`]
/// when no name is left, and [`ItemError::Database`] when the update fails.
pub async fn update_credentials(
    conn: &mut PgConnection,
    family_id: Uuid,
    item_id: Uuid,
    update: CredentialsUpdate,
    now: NaiveDateTime,
) -> Result<IbkrItem, ItemError> {
    let current = find(&mut *conn, family_id, item_id)
        .await?
        .ok_or(ItemError::NotFound)?;

    let name = update
        .name
        .filter(|name| is_present(name))
        .or(current.name)
        .unwrap_or_default();
    check_name(&name)?;
    let query_id = update
        .query_id
        .filter(|query_id| is_present(query_id.as_str()))
        .or(current.query_id);
    let token = update
        .token
        .filter(|token| is_present(token.as_str()))
        .or(current.token);

    let item = sqlx::query_as(
        "UPDATE ibkr_items SET name = $3, query_id = $4, token = $5, status = $6, updated_at = $7 \
         WHERE family_id = $1 AND id = $2 RETURNING *",
    )
    .bind(family_id)
    .bind(item_id)
    .bind(&name)
    .bind(query_id)
    .bind(token)
    .bind(ItemStatus::Good.as_str())
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    Ok(item)
}

/// Stores a statement payload on the item and marks it good (`IbkrItem#upsert_ibkr_snapshot!`).
/// The payload is encrypted as Sure's `encrypts :raw_payload` does.
///
/// # Errors
///
/// Returns the database error when the update fails.
pub async fn upsert_ibkr_snapshot(
    conn: &mut PgConnection,
    item_id: Uuid,
    payload: &Value,
    now: NaiveDateTime,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE ibkr_items SET raw_payload = $2, status = $3, updated_at = $4 WHERE id = $1",
    )
    .bind(item_id)
    .bind(EncryptedJson::to_column(payload))
    .bind(ItemStatus::Good.as_str())
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Sets the status of an item (`IbkrItem#requires_update!` and `#good!`).
///
/// # Errors
///
/// Returns the database error when the update fails.
pub async fn set_status(
    conn: &mut PgConnection,
    item_id: Uuid,
    status: ItemStatus,
    now: NaiveDateTime,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE ibkr_items SET status = $2, updated_at = $3 WHERE id = $1")
        .bind(item_id)
        .bind(status.as_str())
        .bind(now)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The IBKR accounts of an item that have a link to an account (`linked_ibkr_accounts`).
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn linked_ibkr_accounts(
    conn: &mut PgConnection,
    item_id: Uuid,
) -> sqlx::Result<Vec<IbkrAccount>> {
    sqlx::query_as(
        "SELECT ia.* FROM ibkr_accounts ia \
         JOIN account_providers ap ON ap.provider_type = $2 AND ap.provider_id = ia.id \
         WHERE ia.ibkr_item_id = $1 ORDER BY ia.created_at, ia.id",
    )
    .bind(item_id)
    .bind(PROVIDER_TYPE)
    .fetch_all(&mut *conn)
    .await
}

/// How many of the item's IBKR accounts are linked (`linked_accounts_count`).
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn linked_accounts_count(conn: &mut PgConnection, item_id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM ibkr_accounts ia \
         JOIN account_providers ap ON ap.provider_type = $2 AND ap.provider_id = ia.id \
         WHERE ia.ibkr_item_id = $1",
    )
    .bind(item_id)
    .bind(PROVIDER_TYPE)
    .fetch_one(&mut *conn)
    .await
}

/// How many of the item's IBKR accounts have no link yet (`unlinked_accounts_count`).
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn unlinked_accounts_count(conn: &mut PgConnection, item_id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM ibkr_accounts ia \
         LEFT JOIN account_providers ap ON ap.provider_type = $2 AND ap.provider_id = ia.id \
         WHERE ia.ibkr_item_id = $1 AND ap.id IS NULL",
    )
    .bind(item_id)
    .bind(PROVIDER_TYPE)
    .fetch_one(&mut *conn)
    .await
}

/// How many IBKR accounts the item's statements have named (`total_accounts_count`).
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn total_accounts_count(conn: &mut PgConnection, item_id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM ibkr_accounts WHERE ibkr_item_id = $1")
        .bind(item_id)
        .fetch_one(&mut *conn)
        .await
}

/// The RSure accounts the item feeds, each once (`IbkrItem#accounts`).
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn accounts(conn: &mut PgConnection, item_id: Uuid) -> sqlx::Result<Vec<Account>> {
    let rows: Vec<Account> = sqlx::query_as(
        "SELECT a.* FROM ibkr_accounts ia \
         JOIN account_providers ap ON ap.provider_type = $2 AND ap.provider_id = ia.id \
         JOIN accounts a ON a.id = ap.account_id \
         WHERE ia.ibkr_item_id = $1 ORDER BY ia.created_at, ia.id",
    )
    .bind(item_id)
    .bind(PROVIDER_TYPE)
    .fetch_all(&mut *conn)
    .await?;
    let mut unique: Vec<Account> = Vec::with_capacity(rows.len());
    for account in rows {
        if !unique.iter().any(|seen| seen.id == account.id) {
            unique.push(account);
        }
    }
    Ok(unique)
}

/// Whether any account has been set up from the item (`has_completed_initial_setup?`).
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn has_completed_initial_setup(
    conn: &mut PgConnection,
    item_id: Uuid,
) -> sqlx::Result<bool> {
    Ok(!accounts(conn, item_id).await?.is_empty())
}

/// The one-line status of the item's accounts on the connection card (`sync_status_summary`).
///
/// # Errors
///
/// Returns the database error when a count query fails.
pub async fn sync_status_summary(conn: &mut PgConnection, item_id: Uuid) -> sqlx::Result<String> {
    let total = total_accounts_count(&mut *conn, item_id).await?;
    let linked = linked_accounts_count(&mut *conn, item_id).await?;
    let unlinked = unlinked_accounts_count(&mut *conn, item_id).await?;

    Ok(if total == 0 {
        t("ibkr_items.sync_status.no_accounts")
    } else if unlinked == 0 {
        t_with("ibkr_items.sync_status.all_linked", &[("count", &linked)])
    } else {
        t_with(
            "ibkr_items.sync_status.partial",
            &[("linked", &linked), ("unlinked", &unlinked)],
        )
    })
}

/// Unlinks every IBKR account of the item, keeping the accounts and their history
/// (`IbkrItem::Unlinking#unlink_all!`). A dry run reports the links without changing them.
///
/// # Errors
///
/// Returns the database error when the query listing the IBKR accounts fails. A failure while
/// unlinking one account is reported in its [`UnlinkResult::error`].
pub async fn unlink_all(
    conn: &mut PgConnection,
    item_id: Uuid,
    mode: UnlinkMode,
) -> sqlx::Result<Vec<UnlinkResult>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM ibkr_accounts WHERE ibkr_item_id = $1 ORDER BY created_at, id",
    )
    .bind(item_id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(account_provider::unlink_all(conn, PROVIDER_TYPE, &ids, mode).await)
}

/// Requests a sync of each account of the item that is neither disabled nor pending deletion
/// (`IbkrItem#schedule_account_syncs`).
///
/// Sure also passes a `parent_sync` and a window end date. `kernel::sync` takes only the window
/// start, so those two are not carried here: the sync record is not linked to a parent, and the
/// window always runs to the account's current date.
///
/// # Errors
///
/// Returns the database error of a failed account lookup or sync request. The caller's transaction
/// should then roll back.
pub async fn schedule_account_syncs(
    conn: &mut PgConnection,
    item_id: Uuid,
    window_start: Option<NaiveDate>,
    now: NaiveDateTime,
) -> sqlx::Result<Vec<AccountSync>> {
    let mut scheduled = Vec::new();
    for account in accounts(&mut *conn, item_id).await? {
        if matches!(
            account.status,
            Some(AccountStatus::Disabled | AccountStatus::PendingDeletion)
        ) {
            continue;
        }
        let requested = sync::request_in(&mut *conn, account.id, window_start, now).await?;
        scheduled.push(AccountSync {
            account_id: account.id,
            sync_id: requested.sync_id,
        });
    }
    Ok(scheduled)
}

/// Flags the item for asynchronous deletion (`DestroyableLater#claim_scheduled_for_deletion`).
/// Returns `true` when this call set the flag and `false` when it was already set.
///
/// The destroy job is not here; it arrives with the rest of the IBKR job handlers.
///
/// # Errors
///
/// Returns the database error when the update fails.
pub async fn claim_scheduled_for_deletion(
    conn: &mut PgConnection,
    item_id: Uuid,
) -> sqlx::Result<bool> {
    let claimed: Option<Uuid> = sqlx::query_scalar(
        "UPDATE ibkr_items SET scheduled_for_deletion = true \
         WHERE id = $1 AND scheduled_for_deletion IS NOT TRUE RETURNING id",
    )
    .bind(item_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(claimed.is_some())
}

/// Clears the deletion flag again, when the destroy job could not be enqueued
/// (`DestroyableLater#restore_scheduled_for_deletion`).
///
/// # Errors
///
/// Returns the database error when the update fails.
pub async fn restore_scheduled_for_deletion(
    conn: &mut PgConnection,
    item_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE ibkr_items SET scheduled_for_deletion = false WHERE id = $1")
        .bind(item_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// `Family::IbkrConnectable#can_connect_ibkr?`. Interactive Brokers is always connectable.
pub fn can_connect_ibkr() -> bool {
    true
}

/// Creates an item for `family_id`, as `Family#create_ibkr_item!`. A blank `item_name` becomes
/// "Interactive Brokers".
///
/// Sure then calls `sync_later` on the item, which enqueues the item's syncer job. That job is not
/// in this module, so the caller enqueues it.
///
/// # Errors
///
/// Returns the same errors as [`create`].
pub async fn create_for_family(
    conn: &mut PgConnection,
    family_id: Uuid,
    query_id: DeterministicText,
    token: RandomText,
    item_name: Option<&str>,
    now: NaiveDateTime,
) -> Result<IbkrItem, ItemError> {
    let name = item_name
        .filter(|name| is_present(name))
        .unwrap_or(DEFAULT_ITEM_NAME)
        .to_string();
    create(
        conn,
        family_id,
        NewItem {
            name,
            query_id,
            token,
        },
        now,
    )
    .await
}

/// Whether `family_id` has an item that is not flagged for deletion and has credentials
/// (`has_ibkr_credentials`). Sure has no method of this name; it is the helper the Providers panel
/// needs, built on the item rules above.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn has_ibkr_credentials(conn: &mut PgConnection, family_id: Uuid) -> sqlx::Result<bool> {
    Ok(active(&mut *conn, family_id)
        .await?
        .iter()
        .any(IbkrItem::credentials_configured))
}
