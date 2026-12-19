//! `IbkrItemsController`: create, update, destroy and sync of a connection.
//!
//! The panel's forms are answered with a Turbo Stream that replaces the panel. Any other request
//! is redirected with a flash, as Sure's `render_provider_panel` does.

use std::collections::HashMap;

use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::db::Db;
use kernel::sync;
use provider_core::account_provider::UnlinkMode;
use provider_core::encrypted::{DeterministicText, RandomText};
use uuid::Uuid;

use super::panel::{self, PanelOptions};
use super::turbo;
use super::{ACCOUNTS_PATH, PANEL_ID, PROVIDERS_PATH, queries};
use crate::models::IbkrItem;
use crate::models::item::{self, CredentialsUpdate, ItemError};
use crate::syncer::KIND;
use ui::i18n::t;

/// The last value a form sent for `key`, as Rails keeps it for a repeated key.
pub fn form_value(fields: &[(String, String)], key: &str) -> Option<String> {
    fields
        .iter()
        .rev()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.clone())
}

/// Whether a field holds text after trimming, Rails' `presence`.
pub fn present(value: &str) -> bool {
    !value.trim().is_empty()
}

/// The family's connection with this id, or `None` when it is not the family's.
pub async fn owned_item(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
) -> Result<Option<IbkrItem>, kernel::AppError> {
    let mut conn = db.acquire().await?;
    Ok(item::find(&mut conn, family_id, id).await?)
}

pub fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

/// `render_provider_panel("ibkr", ...)`: a Turbo Stream that replaces the panel with its alert and
/// the notice, or, for a request that is not a panel request, a redirect carrying the flash.
pub async fn panel_response(
    state: &AppState,
    family_id: Uuid,
    headers: &HeaderMap,
    jar: SignedCookieJar,
    flash: Flash,
    fallback: &str,
    new_item_name: Option<String>,
) -> Result<Response, kernel::AppError> {
    if !super::is_panel_request(headers) {
        return Ok(turbo::redirect_with(
            jar,
            &flash,
            fallback,
            StatusCode::SEE_OTHER,
        ));
    }
    let (notice, alert) = (flash.notice, flash.alert);
    let html = panel::render(
        &state.db,
        family_id,
        PanelOptions {
            error: alert.clone(),
            new_item_name,
        },
    )
    .await?;
    let streams = format!(
        "{}{}",
        turbo::replace(PANEL_ID, &html),
        turbo::flash_stream(notice.as_deref(), alert.as_deref())
    );
    let status = if alert.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    Ok(turbo::stream(status, &streams))
}

/// `POST /ibkr_items`: `IbkrItemsController#create`.
pub async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let typed_name = form_value(&fields, "ibkr_item[name]").unwrap_or_default();
    let query_id = form_value(&fields, "ibkr_item[query_id]").unwrap_or_default();
    let token = form_value(&fields, "ibkr_item[token]").unwrap_or_default();
    let family_id = current.family.id;
    let db = &state.db;

    let mut errors = Vec::new();
    if !present(&query_id) {
        errors.push("Query can't be blank".to_string());
    }
    if !present(&token) {
        errors.push("Token can't be blank".to_string());
    }
    if !errors.is_empty() {
        return panel_response(
            &state,
            family_id,
            &headers,
            jar,
            Flash::alert(errors.join(", ")),
            PROVIDERS_PATH,
            Some(typed_name),
        )
        .await;
    }

    let name = if present(&typed_name) {
        typed_name.clone()
    } else {
        default_item_name(db, family_id).await?
    };
    let now = Utc::now().naive_utc();
    let mut tx = db.begin().await?;
    let created = item::create_for_family(
        &mut tx,
        family_id,
        DeterministicText::new(&query_id),
        RandomText::new(&token),
        Some(&name),
        now,
    )
    .await;
    let item = match created {
        Ok(item) => item,
        Err(error) => {
            return panel_response(
                &state,
                family_id,
                &headers,
                jar,
                Flash::alert(error.to_string()),
                PROVIDERS_PATH,
                Some(typed_name),
            )
            .await;
        }
    };
    tx.commit().await?;
    sync::request_item(db, KIND, item.id, None).await?;

    Ok(turbo::redirect_with(
        jar,
        &Flash::notice(t("ibkr_items.create.success")),
        ACCOUNTS_PATH,
        StatusCode::SEE_OTHER,
    ))
}

/// `Family#ibkr_items` names: "Interactive Brokers", then "Interactive Brokers 2", "... 3" and so on,
/// skipping names in use.
async fn default_item_name(db: &Db, family_id: Uuid) -> Result<String, kernel::AppError> {
    let base = t("ibkr_items.defaults.name");
    let mut conn = db.acquire().await?;
    let existing: Vec<String> = item::active(&mut conn, family_id)
        .await?
        .into_iter()
        .filter_map(|item| item.name)
        .collect();
    if !existing.contains(&base) {
        return Ok(base);
    }
    Ok((2..)
        .map(|n| format!("{base} {n}"))
        .find(|name| !existing.contains(name))
        .unwrap_or(base))
}

/// `PATCH /ibkr_items/:id`: `IbkrItemsController#update`. A blank field keeps what is stored.
pub async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let db = &state.db;
    if owned_item(db, family_id, id).await?.is_none() {
        return Ok(not_found());
    }

    let update = CredentialsUpdate {
        name: form_value(&fields, "ibkr_item[name]").filter(|name| present(name)),
        query_id: form_value(&fields, "ibkr_item[query_id]")
            .filter(|query_id| present(query_id))
            .map(|query_id| DeterministicText::new(&query_id)),
        token: form_value(&fields, "ibkr_item[token]")
            .filter(|token| present(token))
            .map(|token| RandomText::new(&token)),
    };
    let now = Utc::now().naive_utc();
    let mut tx = db.begin().await?;
    match item::update_credentials(&mut tx, family_id, id, update, now).await {
        Ok(_) => {
            tx.commit().await?;
            request_sync_unless_running(db, id).await?;
            panel_response(
                &state,
                family_id,
                &headers,
                jar,
                Flash::notice(t("ibkr_items.update.success")),
                ACCOUNTS_PATH,
                None,
            )
            .await
        }
        Err(ItemError::NotFound) => Ok(not_found()),
        Err(error) => {
            tx.rollback().await?;
            panel_response(
                &state,
                family_id,
                &headers,
                jar,
                Flash::alert(error.to_string()),
                PROVIDERS_PATH,
                None,
            )
            .await
        }
    }
}

/// `DELETE /ibkr_items/:id`: `IbkrItemsController#destroy`. The links are removed and the accounts
/// kept, then the connection is flagged for deletion (`destroy_later`).
///
/// The deletion job itself is not in this crate yet, so a flagged connection stays hidden until it is.
pub async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let db = &state.db;
    if owned_item(db, family_id, id).await?.is_none() {
        return Ok(not_found());
    }

    let mut unlink = db.begin().await?;
    match item::unlink_all(&mut unlink, id, UnlinkMode::Apply).await {
        Ok(_) => unlink.commit().await?,
        Err(error) => {
            unlink.rollback().await?;
            tracing::warn!(%error, "IBKR unlink during destroy failed");
        }
    }

    // `destroy_later`: the flag and the job commit together, so a failed enqueue leaves the flag
    // unset and the user can try again.
    let mut flag = db.begin().await?;
    if item::claim_scheduled_for_deletion(&mut flag, id).await? {
        kernel::jobs::enqueue(
            &mut *flag,
            crate::syncer::DESTROY_ITEM_JOB,
            &serde_json::json!({ "item_id": id }),
        )
        .await?;
    }
    flag.commit().await?;

    Ok(turbo::redirect_with(
        jar,
        &Flash::notice(t("ibkr_items.destroy.success")),
        PROVIDERS_PATH,
        StatusCode::SEE_OTHER,
    ))
}

/// `POST /ibkr_items/:id/sync`: `IbkrItemsController#sync`, answered for the panel, for a JSON
/// client, or by redirecting back.
pub async fn sync(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let db = &state.db;
    if owned_item(db, family_id, id).await?.is_none() {
        return Ok(not_found());
    }
    request_sync_unless_running(db, id).await?;

    if query.get("source").map(String::as_str) == Some("panel") {
        return panel_response(
            &state,
            family_id,
            &headers,
            jar,
            Flash::notice(t("settings.providers.sync_provider_in_progress")),
            PROVIDERS_PATH,
            None,
        )
        .await;
    }

    let accept = headers
        .get(axum::http::header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if accept.contains("json") && !accept.contains("html") {
        return Ok(StatusCode::OK.into_response());
    }
    let target = turbo::same_host_referer(&headers).unwrap_or_else(|| ACCOUNTS_PATH.to_string());
    Ok(turbo::redirect_to(&target, StatusCode::FOUND))
}

/// `sync_later unless syncing?`: requests a sync of the item unless one is pending or running.
pub async fn request_sync_unless_running(db: &Db, item_id: Uuid) -> Result<(), kernel::AppError> {
    let mut conn = db.acquire().await?;
    if queries::syncing(&mut conn, item_id).await? {
        return Ok(());
    }
    drop(conn);
    sync::request_item(db, KIND, item_id, None).await?;
    Ok(())
}
