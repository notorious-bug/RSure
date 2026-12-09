//! Sure's `Category::DeletionsController`: the dialog that deletes a category with transactions,
//! and the delete that moves them to a replacement (or clears them).

use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use ui::i18n::t;
use uuid::Uuid;

use super::controller::modal_fragment;
use super::request::{Fields, is_guest, not_permitted, redirect, redirect_with, uuid_field};
use super::views;
use crate::models::category as model;

/// `GET /categories/{id}/deletions/new`: the dialog that asks what to do with the transactions.
pub(super) async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(not_permitted(&headers, &state));
    }
    let categories = model::list_by_hierarchy(&state.db, current.family.id).await?;
    let Some(category) = categories.iter().find(|candidate| candidate.id == id) else {
        return Ok(redirect("/categories"));
    };
    let replacements: Vec<_> = categories
        .iter()
        .filter(|candidate| candidate.id != id)
        .cloned()
        .collect();
    let dialog = views::deletion_dialog(category, &replacements, &categories);
    Ok(modal_fragment(StatusCode::OK, dialog))
}

/// `POST /categories/{id}/deletions`: deletes the category, moving its transactions to the
/// replacement the form names, or clearing them when none is named.
pub(super) async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    if is_guest(&current) {
        return Ok(not_permitted(&headers, &state));
    }
    let replacement = uuid_field(&fields, "replacement_category_id")
        .ok()
        .flatten();
    match model::replace_and_destroy(&state.db, current.family.id, id, replacement).await {
        Ok(()) => {
            let notice = Flash::notice(t("categories.destroy.success"));
            Ok(redirect_with(&headers, &state, "/transactions", &notice))
        }
        Err(error) => {
            let alert = Flash::alert(error.full_messages().join(", "));
            Ok(redirect_with(&headers, &state, "/transactions", &alert))
        }
    }
}
