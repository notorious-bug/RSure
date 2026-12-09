//! Sure's `Category::DropdownsController`: the category picker of a transaction, and the
//! assignment it submits. Assigning records the category's use and asks the account to resync.

use std::collections::HashMap;

use axum::extract::{Form, Query, State};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::db::Db;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::request::{Fields, is_guest, redirect, uuid_field};
use super::views::{self, DropdownTransaction, DropdownView};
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
        is_transfer: false,
    };
    let view = DropdownView {
        selected,
        categories: &categories,
        recent: &recent,
        transaction: &transaction,
        can_create: !is_guest(&current) && !current.family.categories_locked,
        locked: current.family.categories_locked,
        guest: is_guest(&current),
    };
    Ok(HtmlResponse(views::dropdown(&view).0).into_response())
}

/// `PATCH /transactions/{entry_id}/category`: assigns the category the form picked, or clears it.
pub(super) async fn assign(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(redirect("/accounts"));
    }
    let Some(transaction) = uuid_field(&fields, "entry[entryable_attributes][id]")
        .ok()
        .flatten()
    else {
        return Ok(redirect("/transactions"));
    };
    let category = uuid_field(&fields, "entry[entryable_attributes][category_id]")
        .ok()
        .flatten();
    assign_category(&state, &current, transaction, category).await?;
    Ok(redirect("/transactions"))
}

/// Sets a transaction's category (or clears it), records the category's use and asks the account
/// to resync the transaction.
pub(super) async fn assign_category(
    state: &AppState,
    current: &CurrentUser,
    transaction_id: Uuid,
    category: Option<Uuid>,
) -> Result<(), kernel::AppError> {
    let Some(row) = transaction_row(&state.db, current.family.id, transaction_id).await? else {
        return Ok(());
    };
    if let Some(category) = category {
        let known: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM categories WHERE id = $1 AND family_id = $2")
                .bind(category)
                .bind(current.family.id)
                .fetch_optional(&state.db)
                .await?;
        if known.is_none() {
            return Ok(());
        }
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE transactions SET category_id = $2, updated_at = now() WHERE id = $1")
        .bind(row.transaction_id)
        .bind(category)
        .execute(&mut *tx)
        .await?;
    if let Some(category) = category {
        sqlx::query("UPDATE categories SET last_used_at = now() WHERE id = $1")
            .bind(category)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    kernel::sync::request(&state.db, row.account_id, None).await?;
    Ok(())
}

/// A family transaction with its entry, or `None` when it is not the family's.
async fn transaction_row(
    db: &Db,
    family_id: Uuid,
    transaction_id: Uuid,
) -> Result<Option<TransactionRow>, kernel::AppError> {
    let row = sqlx::query_as(
        "SELECT t.id AS transaction_id, e.id AS entry_id, e.account_id, e.amount, e.excluded, \
         t.category_id \
         FROM transactions t \
         JOIN entries e ON e.entryable_id = t.id AND e.entryable_type = 'Transaction' \
         JOIN accounts a ON a.id = e.account_id \
         WHERE t.id = $1 AND a.family_id = $2",
    )
    .bind(transaction_id)
    .bind(family_id)
    .fetch_optional(db)
    .await?;
    Ok(row)
}
