//! Reads the IBKR screens need that the model layer does not have: the sync state of an item, the
//! accounts the setup dialog offers, and the statuses the Sure views compute in Ruby.
//!
//! Every query is scoped to a family or to an item of one, as the handlers pass them in.

use chrono::NaiveDateTime;
use kernel::models::Account;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::models::{IbkrAccount, PROVIDER_TYPE};

/// `IbkrItem#syncing?`: the item has a sync that is pending or running.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn syncing(conn: &mut PgConnection, item_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM syncs WHERE syncable_type = 'IbkrItem' \
           AND syncable_id = $1 AND status IN ('pending', 'syncing'))",
    )
    .bind(item_id)
    .fetch_one(&mut *conn)
    .await
}

/// The status of the item's newest sync, or `None` when it never synced.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn latest_sync_status(
    conn: &mut PgConnection,
    item_id: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "SELECT status::text FROM syncs WHERE syncable_type = 'IbkrItem' AND syncable_id = $1 \
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(item_id)
    .fetch_optional(&mut *conn)
    .await
    .map(Option::flatten)
}

/// `IbkrItem#last_synced_at`: when the item's newest completed sync finished.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn last_synced_at(
    conn: &mut PgConnection,
    item_id: Uuid,
) -> sqlx::Result<Option<NaiveDateTime>> {
    sqlx::query_scalar(
        "SELECT max(completed_at) FROM syncs WHERE syncable_type = 'IbkrItem' \
           AND syncable_id = $1 AND status = 'completed'",
    )
    .bind(item_id)
    .fetch_one(&mut *conn)
    .await
}

/// Every IBKR account the item's statements have named, in discovery order (`ibkr_accounts`).
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn ibkr_accounts(
    conn: &mut PgConnection,
    item_id: Uuid,
) -> sqlx::Result<Vec<IbkrAccount>> {
    sqlx::query_as("SELECT * FROM ibkr_accounts WHERE ibkr_item_id = $1 ORDER BY created_at, id")
        .bind(item_id)
        .fetch_all(&mut *conn)
        .await
}

/// The IBKR accounts of a family's active items that no RSure account is linked to yet
/// (`select_existing_account`), most recently updated first. `item_id` narrows to one item.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn unlinked_ibkr_accounts(
    conn: &mut PgConnection,
    family_id: Uuid,
    item_id: Option<Uuid>,
) -> sqlx::Result<Vec<IbkrAccount>> {
    sqlx::query_as(
        "SELECT ia.* FROM ibkr_accounts ia \
         JOIN ibkr_items ii ON ii.id = ia.ibkr_item_id \
         LEFT JOIN account_providers ap ON ap.provider_type = $2 AND ap.provider_id = ia.id \
         WHERE ii.family_id = $1 AND ii.scheduled_for_deletion IS NOT TRUE \
           AND ($3::uuid IS NULL OR ii.id = $3) AND ap.id IS NULL \
         ORDER BY ia.updated_at DESC NULLS LAST, ia.created_at DESC",
    )
    .bind(family_id)
    .bind(PROVIDER_TYPE)
    .bind(item_id)
    .fetch_all(&mut *conn)
    .await
}

/// The family's manual investment accounts that no provider is linked to, by name
/// (`linkable_accounts` of `setup_accounts`). Only visible accounts are offered.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn linkable_investment_accounts(
    conn: &mut PgConnection,
    family_id: Uuid,
) -> sqlx::Result<Vec<Account>> {
    sqlx::query_as(
        "SELECT a.* FROM accounts a \
         WHERE a.family_id = $1 AND a.accountable_type = 'Investment' \
           AND a.status IN ('draft', 'active') \
           AND NOT EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id) \
         ORDER BY a.name",
    )
    .bind(family_id)
    .fetch_all(&mut *conn)
    .await
}

/// Whether any provider is linked to the account (`account.account_providers.any?`).
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn has_account_provider(conn: &mut PgConnection, account_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM account_providers WHERE account_id = $1)")
        .bind(account_id)
        .fetch_one(&mut *conn)
        .await
}

/// The family's account with this id, when it has one.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn family_account(
    conn: &mut PgConnection,
    family_id: Uuid,
    account_id: Uuid,
) -> sqlx::Result<Option<Account>> {
    sqlx::query_as("SELECT * FROM accounts WHERE family_id = $1 AND id = $2")
        .bind(family_id)
        .bind(account_id)
        .fetch_optional(&mut *conn)
        .await
}

/// Sets `pending_account_setup` on an item (`IbkrItem#update!` in `complete_account_setup`).
///
/// # Errors
///
/// Returns the database error when the update fails.
pub async fn set_pending_account_setup(
    conn: &mut PgConnection,
    item_id: Uuid,
    pending: bool,
    now: NaiveDateTime,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE ibkr_items SET pending_account_setup = $2, updated_at = $3 WHERE id = $1")
        .bind(item_id)
        .bind(pending)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    Ok(())
}
