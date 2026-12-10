//! Sure's `TransferMatchesController`: the manual "match as transfer" dialog, the create that links
//! this transaction to an existing opposite one or to a new counterpart in a target account, and
//! "Not a transfer" on the list's transfer hint. Single user: the account permission checks are gone;
//! every lookup stays scoped to the family.

use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::NaiveDate;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::db::Db;
use kernel::models::TransferStatus;
use rust_decimal::Decimal;
use sqlx::PgConnection;
use ui::i18n::t;
use uuid::Uuid;

use super::http::{
    Fields, accepts_turbo_stream, back_or, field, modal_fragment, redirect_with,
    turbo_stream_remove,
};
use super::views;
use crate::candidates;
use crate::matcher::DATE_WINDOW;
use crate::model;

/// An entry the family owns, with its account (`Current.accessible_entries.find`).
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct EntryRow {
    pub entry_id: Uuid,
    pub transaction_id: Uuid,
    pub account_id: Uuid,
    pub account_name: Option<String>,
    pub amount: Decimal,
    pub currency: Option<String>,
    pub date: Option<NaiveDate>,
    pub name: Option<String>,
}

/// An account a match can target: the family's, other than the entry's own.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct AccountRow {
    pub id: Uuid,
    pub name: Option<String>,
}

/// The loads the dialog needs: the accounts to match into and the counterparts of the candidates.
pub(crate) async fn find_entry(
    db: &Db,
    family_id: Uuid,
    entry_id: Uuid,
) -> sqlx::Result<Option<EntryRow>> {
    sqlx::query_as(
        "SELECT entries.id AS entry_id, entries.entryable_id AS transaction_id, entries.account_id, \
                accounts.name AS account_name, entries.amount, entries.currency, entries.date, entries.name \
         FROM entries JOIN accounts ON accounts.id = entries.account_id \
         WHERE entries.id = $1 AND entries.entryable_type = 'Transaction' AND accounts.family_id = $2",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(db)
    .await
}

/// `Current.family.accounts.visible.alphabetically.where.not(id: entry.account_id)`.
async fn match_targets(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry_account: Uuid,
) -> sqlx::Result<Vec<AccountRow>> {
    sqlx::query_as(
        "SELECT id, name FROM accounts \
         WHERE family_id = $1 AND id <> $2 AND status IN ('draft', 'active') \
         ORDER BY name",
    )
    .bind(family_id)
    .bind(entry_account)
    .fetch_all(conn)
    .await
}

/// `@candidate_entries`: the counterpart entries of the family-wide candidates, in candidate order,
/// limited to the accounts the dialog offers.
async fn candidate_entries(
    conn: &mut PgConnection,
    entry: &EntryRow,
    accounts: &[AccountRow],
) -> Result<Vec<EntryRow>, kernel::AppError> {
    let rows = candidates::transaction_transfer_match_candidates(
        &mut *conn,
        entry.transaction_id,
        DATE_WINDOW,
        candidates::manual_match_exchange_rate_tolerance(),
    )
    .await?;
    let counterpart_ids: Vec<Uuid> = rows
        .iter()
        .map(|row| {
            if entry.amount.is_sign_negative() {
                row.outflow_transaction_id
            } else {
                row.inflow_transaction_id
            }
        })
        .collect();
    let account_ids: Vec<Uuid> = accounts.iter().map(|account| account.id).collect();
    let found: Vec<EntryRow> = sqlx::query_as(
        "SELECT entries.id AS entry_id, entries.entryable_id AS transaction_id, entries.account_id, \
                accounts.name AS account_name, entries.amount, entries.currency, entries.date, entries.name \
         FROM entries JOIN accounts ON accounts.id = entries.account_id \
         WHERE entries.entryable_type = 'Transaction' AND entries.entryable_id = ANY($1) \
           AND entries.account_id = ANY($2)",
    )
    .bind(&counterpart_ids)
    .bind(&account_ids)
    .fetch_all(&mut *conn)
    .await?;
    Ok(counterpart_ids
        .iter()
        .filter_map(|id| {
            found
                .iter()
                .find(|entry| entry.transaction_id == *id)
                .cloned()
        })
        .collect())
}

/// `GET /transactions/{transaction_id}/transfer_match/new`: the match dialog for an entry.
pub(super) async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(entry_id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let Some(entry) = find_entry(&state.db, current.family.id, entry_id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let mut conn = state.db.acquire().await?;
    let accounts = match_targets(&mut conn, current.family.id, entry.account_id).await?;
    let candidates = candidate_entries(&mut conn, &entry, &accounts).await?;
    let dialog = views::new_dialog(&entry, &candidates, &accounts);
    Ok(modal_fragment(dialog))
}

/// The two sides of a match: the transaction and its counterpart, as inflow and outflow.
struct Legs {
    inflow: Uuid,
    outflow: Uuid,
}

/// `POST /transactions/{transaction_id}/transfer_match`: links the entry to a candidate, or to a new
/// counterpart in the target account, and confirms the transfer.
pub(super) async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(entry_id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let Some(entry) = find_entry(&state.db, current.family.id, entry_id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let method = field(&fields, "transfer_match[method]").unwrap_or("");
    let mut tx = state.db.begin().await?;

    let (legs, amount) = if method == "new" {
        let Some(target_id) = uuid_param(&fields, "transfer_match[target_account_id]") else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        let Some(target_name) = account_name(&mut tx, current.family.id, target_id).await? else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        let name = if entry.amount.is_sign_negative() {
            entry.account_name.clone().unwrap_or_default()
        } else {
            target_name
        };
        let counterpart = insert_counterpart(&mut tx, &entry, target_id, &name).await?;
        (ordered(&entry, counterpart), entry.amount.abs())
    } else {
        let Some(matched_id) = uuid_param(&fields, "transfer_match[matched_entry_id]") else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        let Some(matched) = find_entry(&state.db, current.family.id, matched_id).await? else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        (ordered(&entry, matched.transaction_id), entry.amount.abs())
    };

    let transfer_id = match existing_transfer(&mut tx, legs.inflow, legs.outflow).await? {
        Some(id) => id,
        None => {
            model::create(
                &mut tx,
                legs.inflow,
                legs.outflow,
                TransferStatus::Confirmed,
                amount,
            )
            .await?
            .id
        }
    };
    model::confirm(&mut tx, transfer_id).await?;
    tx.commit().await?;

    let mut conn = state.db.acquire().await?;
    model::sync_accounts_later(&mut conn, transfer_id).await?;
    crate::announce::entries_changed(
        &state,
        current.family.id,
        transfer_id,
        kernel::hooks::EntryChange::Updated,
    )
    .await;

    let notice = Flash::notice(t("transfer_matches.create.success"));
    Ok(redirect_with(
        &headers,
        &state,
        &back_or(&headers, "/transactions"),
        &notice,
    ))
}

/// `DELETE /transactions/{transaction_id}/transfer_match`: "Not a transfer" on the transfer hint.
pub(super) async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(entry_id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let Some(entry) = find_entry(&state.db, current.family.id, entry_id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let mut conn = state.db.acquire().await?;
    candidates::dismiss_transfer_hint(&mut conn, current.family.id, entry.transaction_id).await?;

    if accepts_turbo_stream(&headers) {
        return Ok(turbo_stream_remove(&format!(
            "transfer_hint_{}",
            entry.transaction_id
        )));
    }
    Ok(super::http::redirect(&back_or(&headers, "/transactions")))
}

/// The legs of a match between `entry` and `counterpart`: the entry is the inflow when its amount is
/// negative (Sure's `entry.amount.negative? ? [entry, other] : [other, entry]`).
fn ordered(entry: &EntryRow, counterpart: Uuid) -> Legs {
    if entry.amount.is_sign_negative() {
        Legs {
            inflow: entry.transaction_id,
            outflow: counterpart,
        }
    } else {
        Legs {
            inflow: counterpart,
            outflow: entry.transaction_id,
        }
    }
}

/// A UUID parameter, `None` when absent or not a UUID (Rails' `find` then fails, answered as 404).
fn uuid_param(fields: &Fields, name: &str) -> Option<Uuid> {
    field(fields, name).and_then(|value| Uuid::parse_str(value.trim()).ok())
}

/// The name of an account of `family_id`, `None` when it is not the family's.
async fn account_name(
    conn: &mut PgConnection,
    family_id: Uuid,
    account_id: Uuid,
) -> sqlx::Result<Option<String>> {
    let row: Option<(Option<String>,)> =
        sqlx::query_as("SELECT name FROM accounts WHERE id = $1 AND family_id = $2")
            .bind(account_id)
            .bind(family_id)
            .fetch_optional(conn)
            .await?;
    Ok(row.map(|(name,)| name.unwrap_or_default()))
}

/// The transfer already joining these two legs, which `find_or_initialize_by` would reuse.
async fn existing_transfer(
    conn: &mut PgConnection,
    inflow: Uuid,
    outflow: Uuid,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM transfers WHERE inflow_transaction_id = $1 AND outflow_transaction_id = $2",
    )
    .bind(inflow)
    .bind(outflow)
    .fetch_optional(conn)
    .await
}

/// Sure's `Transaction.new(entry: target_account.entries.build(...))` for a new counterpart: the
/// opposite amount in the target account, protected from provider sync (`user_modified`).
async fn insert_counterpart(
    conn: &mut PgConnection,
    entry: &EntryRow,
    account_id: Uuid,
    name: &str,
) -> sqlx::Result<Uuid> {
    let now = chrono::Utc::now().naive_utc();
    let transaction_id = Uuid::new_v4();
    sqlx::query("INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, $2, $2)")
        .bind(transaction_id)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, entryable_id, \
         user_modified, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'Transaction', $7, TRUE, $8, $8)",
    )
    .bind(Uuid::new_v4())
    .bind(account_id)
    .bind(-entry.amount)
    .bind(entry.currency.as_deref())
    .bind(entry.date)
    .bind(format!("Transfer to {name}"))
    .bind(transaction_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(transaction_id)
}
