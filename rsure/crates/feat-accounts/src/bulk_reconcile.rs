//! Sure's `AccountsController#reconcile_all`: one reconciliation status on every transaction of a
//! manually entered account. Valuations, split parents and other accounts are left alone, and so
//! are the statement columns.

use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use ui::i18n::t;
use uuid::Uuid;

use crate::accounts;
use crate::handlers::{Fields, redirect_with_flash};

/// The statuses a transaction can be bulk-set to, as Sure's `Entry.reconciled_statuses`.
const STATUSES: [&str; 3] = ["unreconciled", "cleared", "reconciled"];

/// `PATCH /accounts/:id/reconcile_all`: sets `reconciled_status` on every transaction of the
/// manual account. The family must have manual reconciliation on.
pub async fn reconcile_all(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<Fields>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    if !current.family.manual_reconciliation {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    if accounts::find_for_family(&state.db, current.family.id, id)
        .await?
        .is_none()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    // The Filter-style menu links carry the status in the query; a form post carries it in the body.
    let status = fields
        .iter()
        .chain(query.iter())
        .rev()
        .find(|(key, _)| key == "reconciled_status")
        .map(|(_, value)| value.as_str())
        .unwrap_or_default();
    let location = format!("/accounts/{id}");
    if !STATUSES.contains(&status) {
        let flash = Flash::alert(t("accounts.reconcile_all.invalid_status"));
        return Ok(redirect_with_flash(
            &state,
            &headers,
            Some(flash),
            &location,
        ));
    }
    let linked: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM account_providers WHERE account_id = $1)")
            .bind(id)
            .fetch_one(&state.db)
            .await?;
    if linked {
        let flash = Flash::alert(t("accounts.reconcile_all.not_manual_account"));
        return Ok(redirect_with_flash(
            &state,
            &headers,
            Some(flash),
            &location,
        ));
    }

    let updated = sqlx::query(
        "UPDATE entries SET reconciled_status = $2, updated_at = now() \
          WHERE account_id = $1 AND entryable_type = 'Transaction' \
            AND NOT EXISTS (SELECT 1 FROM entries child WHERE child.parent_entry_id = entries.id)",
    )
    .bind(id)
    .bind(status)
    .execute(&state.db)
    .await?
    .rows_affected();

    let key = if updated == 1 {
        "accounts.reconcile_all.success.one"
    } else {
        "accounts.reconcile_all.success.other"
    };
    let status_label = t(&format!("transactions.reconcile.statuses.{status}"));
    let message = ui::i18n::t_with(key, &[("count", &updated), ("status", &status_label)]);
    Ok(redirect_with_flash(
        &state,
        &headers,
        Some(Flash::notice(message)),
        &location,
    ))
}
