use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{NaiveDate, Utc};
use kernel::AppState;
use kernel::auth::{CurrentUser, flash::Flash};
use kernel::models::{AccountableType, EntryableType};
use sqlx::{Executor, PgConnection, Postgres};
use ui::i18n::t;
use uuid::Uuid;

use crate::handlers::redirect_with_flash;

pub(crate) async fn is_linked<'a>(
    db: impl Executor<'a, Database = Postgres>,
    id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM accounts a WHERE a.id = $1 AND (
            EXISTS (SELECT 1 FROM account_providers p WHERE p.account_id = a.id)
            OR EXISTS (SELECT 1 FROM plaid_accounts p WHERE p.id = a.plaid_account_id)
            OR EXISTS (SELECT 1 FROM simplefin_accounts s WHERE s.id = a.simplefin_account_id)
        ))",
    )
    .bind(id)
    .fetch_one(db)
    .await
}

pub async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    let mut tx = state.db.begin().await?;
    let account: Option<(Option<String>, Option<Uuid>)> = sqlx::query_as(
        "SELECT accountable_type, accountable_id FROM accounts
         WHERE id = $1 AND family_id = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(current.family.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((kind, accountable_id)) = account else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    if is_linked(&mut *tx, id).await? {
        return Ok(redirect_with_flash(
            &state,
            &headers,
            Some(Flash::alert(t("accounts.destroy.cannot_delete_linked"))),
            &format!("/accounts/{id}"),
        ));
    }
    let Some(kind) = kind.as_deref().and_then(AccountableType::parse) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };

    remove_account(&mut tx, current.family.id, id, kind, accountable_id).await?;
    tx.commit().await?;
    Ok(redirect_with_flash(
        &state,
        &headers,
        Some(Flash::notice(t("accounts.destroy.deleted"))),
        "/accounts",
    ))
}

async fn remove_account(
    conn: &mut PgConnection,
    family_id: Uuid,
    id: Uuid,
    kind: AccountableType,
    accountable_id: Option<Uuid>,
) -> anyhow::Result<()> {
    let transaction_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT entryable_id FROM entries WHERE account_id = $1
           AND entryable_type = 'Transaction' AND entryable_id IS NOT NULL",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    let transfer_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM transfers WHERE inflow_transaction_id = ANY($1)
           OR outflow_transaction_id = ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(&transaction_ids)
    .fetch_all(&mut *conn)
    .await?;
    let affected: Vec<(Uuid, Option<NaiveDate>)> = sqlx::query_as(
        "SELECT e.account_id, min(e.date)
         FROM entries e JOIN accounts a ON a.id = e.account_id
         JOIN transactions t ON e.entryable_type = 'Transaction' AND t.id = e.entryable_id
         WHERE a.family_id = $1 AND e.account_id <> $2 AND (
             t.transfer_id = ANY($3) OR t.id IN (
                 SELECT inflow_transaction_id FROM transfers WHERE id = ANY($3)
                 UNION SELECT outflow_transaction_id FROM transfers WHERE id = ANY($3)
             )
         )
         GROUP BY e.account_id ORDER BY e.account_id",
    )
    .bind(family_id)
    .bind(id)
    .bind(&transfer_ids)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM taggings WHERE taggable_type = 'Transaction' AND (
             taggable_id = ANY($1) OR taggable_id IN (
                 SELECT id FROM transactions WHERE transfer_id = ANY($2)
                   AND id NOT IN (
                       SELECT inflow_transaction_id FROM transfers WHERE id = ANY($2)
                       UNION SELECT outflow_transaction_id FROM transfers WHERE id = ANY($2)
                   )
             )
         )",
    )
    .bind(&transaction_ids)
    .bind(&transfer_ids)
    .execute(&mut *conn)
    .await?;
    for transfer_id in transfer_ids {
        feat_transfers::model::destroy(conn, transfer_id).await?;
    }

    // Sure's polymorphic associations have no SQL cascade to their detail tables.
    let entries: Vec<(Option<String>, Option<Uuid>)> = sqlx::query_as(
        "DELETE FROM entries WHERE account_id = $1 RETURNING entryable_type, entryable_id",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    for kind in EntryableType::ALL {
        let ids: Vec<_> = entries
            .iter()
            .filter(|(stored, _)| stored.as_deref() == Some(kind.as_str()))
            .filter_map(|(_, id)| *id)
            .collect();
        let delete = format!("DELETE FROM {} WHERE id = ANY($1)", kind.table());
        sqlx::query(sqlx::AssertSqlSafe(delete))
            .bind(ids)
            .execute(&mut *conn)
            .await?;
    }

    // Keep uploaded statements and their imports, moving linked statements back to the inbox.
    sqlx::query(
        "UPDATE account_statements SET account_id = NULL, review_status = 'unmatched',
             match_confidence = NULL, updated_at = timezone('UTC', now()) WHERE account_id = $1",
    )
    .bind(id)
    .execute(&mut *conn)
    .await?;
    for statement in [
        "DELETE FROM import_mappings WHERE mappable_type = 'Account' AND mappable_id = $1",
        "DELETE FROM account_shares WHERE account_id = $1",
        "DELETE FROM goal_pledges WHERE account_id = $1",
        "DELETE FROM goal_accounts WHERE account_id = $1",
        "DELETE FROM accounts WHERE id = $1",
    ] {
        sqlx::query(statement).bind(id).execute(&mut *conn).await?;
    }
    if kind == AccountableType::Property {
        sqlx::query(
            "DELETE FROM addresses WHERE addressable_type = 'Property' AND addressable_id = $1",
        )
        .bind(accountable_id)
        .execute(&mut *conn)
        .await?;
    }
    let delete = format!("DELETE FROM {} WHERE id = $1", kind.table());
    sqlx::query(sqlx::AssertSqlSafe(delete))
        .bind(accountable_id)
        .execute(&mut *conn)
        .await?;

    let now = Utc::now().naive_utc();
    for (account_id, date) in affected {
        kernel::sync::request_in(conn, account_id, date, now).await?;
    }
    Ok(())
}
