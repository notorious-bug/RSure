//! `account_providers`: the link between a provider account (an `ibkr_accounts` row, for example)
//! and the Sure-style account it feeds. Ports `IbkrAccount#ensure_account_provider!`, the uniqueness
//! rules of `AccountProvider`, and `ProviderItem::Unlinking#unlink_all!`.
//!
//! Family scoping: these functions take ids and do not check the family themselves. Callers pass
//! provider account ids and account ids they have already loaded through a family-scoped query.

use chrono::NaiveDateTime;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

const ACCOUNT_AND_TYPE_INDEX: &str = "index_account_providers_on_account_and_provider_type";
const PROVIDER_AND_TYPE_INDEX: &str = "index_account_providers_on_provider_type_and_provider_id";

/// A row of `account_providers`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct AccountProvider {
    pub id: Uuid,
    pub account_id: Uuid,
    pub provider_type: String,
    pub provider_id: Uuid,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

/// Why a link could not be written.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    /// The account already has a link of this provider type to another provider account.
    #[error("the account already has a {provider_type} link to another provider account")]
    AccountAlreadyLinked {
        provider_type: String,
        account_id: Uuid,
    },
    /// The provider account is already linked to a different account. Only reached when a
    /// concurrent link wins the race after the existence check.
    #[error("the provider account is already linked to another account")]
    ProviderAlreadyLinked {
        provider_type: String,
        provider_id: Uuid,
    },
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Whether [`unlink_all`] reports the links it would remove or removes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnlinkMode {
    /// Remove the links and detach their holdings.
    Apply,
    /// Report the links without changing anything.
    DryRun,
}

/// What [`unlink_all`] did for one provider account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnlinkResult {
    pub provider_account_id: Uuid,
    pub provider_link_ids: Vec<Uuid>,
    /// Set when the links of this provider account could not be removed. Its holdings and links
    /// are then unchanged, and the other provider accounts are still processed.
    pub error: Option<String>,
}

/// The link of a provider account, if it has one.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn find_for_provider(
    conn: &mut PgConnection,
    provider_type: &str,
    provider_id: Uuid,
) -> Result<Option<AccountProvider>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM account_providers WHERE provider_type = $1 AND provider_id = $2")
        .bind(provider_type)
        .bind(provider_id)
        .fetch_optional(conn)
        .await
}

/// The link of an account to a provider account of this type, if it has one.
///
/// # Errors
///
/// Returns the database error when the query fails.
pub async fn find_for_account(
    conn: &mut PgConnection,
    account_id: Uuid,
    provider_type: &str,
) -> Result<Option<AccountProvider>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM account_providers WHERE account_id = $1 AND provider_type = $2")
        .bind(account_id)
        .bind(provider_type)
        .fetch_optional(conn)
        .await
}

/// Links a provider account to an account, as `IbkrAccount#ensure_account_provider!` does.
///
/// If the provider account already has a link, it is returned, moved to `account_id` when that
/// differs. Otherwise a link is created. The account row is locked for the write, as Sure's
/// `AccountProvider` validation does, so run this in the caller's transaction.
///
/// # Errors
///
/// Returns [`LinkError::AccountAlreadyLinked`] when `account_id` already has a link of this type to
/// another provider account, and [`LinkError::Database`] for any other failure.
pub async fn ensure_link(
    conn: &mut PgConnection,
    provider_type: &str,
    provider_id: Uuid,
    account_id: Uuid,
    now: NaiveDateTime,
) -> Result<AccountProvider, LinkError> {
    sqlx::query("SELECT id FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(account_id)
        .fetch_optional(&mut *conn)
        .await?;

    if let Some(existing) = find_for_provider(&mut *conn, provider_type, provider_id).await? {
        if existing.account_id == account_id {
            return Ok(existing);
        }
        refuse_if_account_linked(&mut *conn, provider_type, account_id).await?;
        return sqlx::query_as(
            "UPDATE account_providers SET account_id = $1, updated_at = $2 WHERE id = $3 RETURNING *",
        )
        .bind(account_id)
        .bind(now)
        .bind(existing.id)
        .fetch_one(&mut *conn)
        .await
        .map_err(|error| map_unique_violation(error, provider_type, provider_id, account_id));
    }

    refuse_if_account_linked(&mut *conn, provider_type, account_id).await?;
    sqlx::query_as(
        "INSERT INTO account_providers \
           (account_id, provider_type, provider_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $4) RETURNING *",
    )
    .bind(account_id)
    .bind(provider_type)
    .bind(provider_id)
    .bind(now)
    .fetch_one(&mut *conn)
    .await
    .map_err(|error| map_unique_violation(error, provider_type, provider_id, account_id))
}

/// Removes every link of each provider account, detaching the holdings that point at them, as
/// `ProviderItem::Unlinking#unlink_all!` does. The provider account rows and the accounts are kept.
///
/// Each provider account is handled in its own savepoint, so a failure is recorded in its
/// [`UnlinkResult::error`] and the rest are still unlinked. Run it inside the caller's transaction
/// for all-or-nothing behaviour across provider accounts, or on a plain connection for one
/// transaction per provider account.
///
/// `provider_account_ids` must already be scoped to the family by the caller.
pub async fn unlink_all(
    conn: &mut PgConnection,
    provider_type: &str,
    provider_account_ids: &[Uuid],
    mode: UnlinkMode,
) -> Vec<UnlinkResult> {
    let mut results = Vec::with_capacity(provider_account_ids.len());
    for &provider_account_id in provider_account_ids {
        let mut result = UnlinkResult {
            provider_account_id,
            provider_link_ids: Vec::new(),
            error: None,
        };
        match mode {
            UnlinkMode::DryRun => {
                match link_ids_of(&mut *conn, provider_type, provider_account_id).await {
                    Ok(ids) => result.provider_link_ids = ids,
                    Err(error) => result.error = Some(error.to_string()),
                }
            }
            UnlinkMode::Apply => {
                if let Err(error) =
                    unlink_one(conn, provider_type, provider_account_id, &mut result).await
                {
                    result.error = Some(error.to_string());
                }
            }
        }
        results.push(result);
    }
    results
}

async fn unlink_one(
    conn: &mut PgConnection,
    provider_type: &str,
    provider_account_id: Uuid,
    result: &mut UnlinkResult,
) -> Result<(), sqlx::Error> {
    let mut tx = conn.begin().await?;
    let link_ids = link_ids_of(&mut tx, provider_type, provider_account_id).await?;
    result.provider_link_ids.clone_from(&link_ids);
    if link_ids.is_empty() {
        return tx.commit().await;
    }
    sqlx::query(
        "UPDATE holdings SET account_provider_id = NULL WHERE account_provider_id = ANY($1)",
    )
    .bind(&link_ids)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM account_providers WHERE id = ANY($1)")
        .bind(&link_ids)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

async fn link_ids_of(
    conn: &mut PgConnection,
    provider_type: &str,
    provider_account_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM account_providers WHERE provider_type = $1 AND provider_id = $2",
    )
    .bind(provider_type)
    .bind(provider_account_id)
    .fetch_all(conn)
    .await
}

async fn refuse_if_account_linked(
    conn: &mut PgConnection,
    provider_type: &str,
    account_id: Uuid,
) -> Result<(), LinkError> {
    match find_for_account(conn, account_id, provider_type).await? {
        Some(_) => Err(LinkError::AccountAlreadyLinked {
            provider_type: provider_type.to_string(),
            account_id,
        }),
        None => Ok(()),
    }
}

/// Maps the two unique indexes of `account_providers` to their typed errors. Any other error stays a
/// database error.
fn map_unique_violation(
    error: sqlx::Error,
    provider_type: &str,
    provider_id: Uuid,
    account_id: Uuid,
) -> LinkError {
    let constraint = error
        .as_database_error()
        .filter(|db| db.is_unique_violation())
        .and_then(|db| db.constraint().map(str::to_string));
    match constraint.as_deref() {
        Some(ACCOUNT_AND_TYPE_INDEX) => LinkError::AccountAlreadyLinked {
            provider_type: provider_type.to_string(),
            account_id,
        },
        Some(PROVIDER_AND_TYPE_INDEX) => LinkError::ProviderAlreadyLinked {
            provider_type: provider_type.to_string(),
            provider_id,
        },
        _ => LinkError::Database(error),
    }
}
