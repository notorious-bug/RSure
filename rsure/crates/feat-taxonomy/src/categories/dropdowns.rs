//! Sure's `Category::DropdownsController`: the category picker of a transaction, and the
//! assignment it submits. Assigning records the category's use and asks the account to resync.

use std::collections::HashMap;

use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use chrono::Utc;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::models::TransactionKind;
use rust_decimal::Decimal;
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use super::request::{Fields, MalformedUuid, malformed_uuid, redirect, uuid_field};
use super::views::{self, DropdownTransaction, DropdownView};
use crate::models::TaxonomyError;
use crate::models::category as model;

/// The categories the dropdown lists the recently used ones of.
const RECENT_LIMIT: i64 = 3;

/// A transaction of the family with its entry, as the dropdown and the assignment read it.
#[derive(Debug, sqlx::FromRow)]
struct TransactionRow {
    transaction_id: Uuid,
    entry_id: Uuid,
    account_id: Uuid,
    amount: Decimal,
    excluded: bool,
    category_id: Option<Uuid>,
    kind: TransactionKind,
}

/// `GET /category/dropdown`: the picker for `transaction_id`, with `category_id` selected.
pub(super) async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let Some(transaction_id) = query
        .get("transaction_id")
        .and_then(|v| Uuid::parse_str(v).ok())
    else {
        return Ok(redirect("/accounts"));
    };
    let Some(row) = transaction_row(&state.db, current.family.id, transaction_id).await? else {
        return Ok(redirect("/accounts"));
    };
    let categories = model::list_by_hierarchy(&state.db, current.family.id).await?;
    let selected_id = query
        .get("category_id")
        .and_then(|value| Uuid::parse_str(value).ok());
    let selected = selected_id.and_then(|id| categories.iter().find(|c| c.id == id));
    let excluding: Vec<Uuid> = selected_id.into_iter().collect();
    let recent =
        model::recently_used_for(&state.db, current.family.id, &excluding, RECENT_LIMIT).await?;
    let transaction = DropdownTransaction {
        transaction_id: row.transaction_id,
        entry_id: row.entry_id,
        grouped: query.get("grouped").cloned(),
        income: row.amount.is_sign_negative(),
        excluded: row.excluded,
        has_category: row.category_id.is_some(),
        is_transfer: row.kind.is_transfer(),
    };
    let view = DropdownView {
        selected,
        categories: &categories,
        recent: &recent,
        transaction: &transaction,
        can_create: !current.family.categories_locked,
        locked: current.family.categories_locked,
    };
    Ok(HtmlResponse(views::dropdown(&view).0).into_response())
}

/// `PATCH /transactions/{entry_id}/category`: assigns the category the form picked, or clears it.
pub(super) async fn assign(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let transaction = match uuid_field(&fields, "entry[entryable_attributes][id]") {
        Ok(Some(transaction)) => transaction,
        Ok(None) => return Ok(redirect("/transactions")),
        Err(MalformedUuid) => return Ok(malformed_uuid()),
    };
    let category = match uuid_field(&fields, "entry[entryable_attributes][category_id]") {
        Ok(category) => category,
        Err(MalformedUuid) => return Ok(malformed_uuid()),
    };
    match assign_category(&state, &current, transaction, category).await {
        Ok(()) => Ok(redirect("/transactions")),
        Err(TaxonomyError::NotFound) => Ok(StatusCode::NOT_FOUND.into_response()),
        Err(error) => Err(error.into()),
    }
}

/// Sets a transaction's category (or clears it) in its own transaction. A transaction or category
/// that is not the family's is `NotFound`, and nothing is written.
pub(super) async fn assign_category(
    state: &AppState,
    current: &CurrentUser,
    transaction_id: Uuid,
    category: Option<Uuid>,
) -> Result<(), TaxonomyError> {
    let mut tx = state.db.begin().await?;
    assign_in(&mut tx, current.family.id, transaction_id, category).await?;
    tx.commit().await?;
    Ok(())
}

/// [`assign_category`] inside the caller's transaction, so a quick create can commit the new category
/// and its assignment together. Records the category's use and asks the account to resync, in the
/// same transaction.
pub(super) async fn assign_in(
    conn: &mut PgConnection,
    family_id: Uuid,
    transaction_id: Uuid,
    category: Option<Uuid>,
) -> Result<(), TaxonomyError> {
    let row = transaction_row(&mut *conn, family_id, transaction_id)
        .await?
        .ok_or(TaxonomyError::NotFound)?;
    if let Some(category) = category {
        let known: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM categories WHERE id = $1 AND family_id = $2)",
        )
        .bind(category)
        .bind(family_id)
        .fetch_one(&mut *conn)
        .await?;
        if !known {
            return Err(TaxonomyError::NotFound);
        }
    }
    sqlx::query(
        "UPDATE transactions SET category_id = $2, updated_at = (now() AT TIME ZONE 'utc') \
         WHERE id = $1",
    )
    .bind(row.transaction_id)
    .bind(category)
    .execute(&mut *conn)
    .await?;
    if let Some(category) = category {
        sqlx::query(
            "UPDATE categories SET last_used_at = (now() AT TIME ZONE 'utc') WHERE id = $1",
        )
        .bind(category)
        .execute(&mut *conn)
        .await?;
    }
    kernel::sync::request_in(conn, row.account_id, None, Utc::now().naive_utc()).await?;
    Ok(())
}

/// A family transaction with its entry, or `None` when it is not the family's.
async fn transaction_row<'e>(
    executor: impl PgExecutor<'e>,
    family_id: Uuid,
    transaction_id: Uuid,
) -> sqlx::Result<Option<TransactionRow>> {
    sqlx::query_as(
        "SELECT t.id AS transaction_id, e.id AS entry_id, e.account_id, e.amount, e.excluded, \
         t.category_id, t.kind \
         FROM transactions t \
         JOIN entries e ON e.entryable_id = t.id AND e.entryable_type = 'Transaction' \
         JOIN accounts a ON a.id = e.account_id \
         WHERE t.id = $1 AND a.family_id = $2",
    )
    .bind(transaction_id)
    .bind(family_id)
    .fetch_optional(executor)
    .await
}
