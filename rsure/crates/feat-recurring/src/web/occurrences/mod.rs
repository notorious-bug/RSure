//! `RecurringOccurrencesController` and the occurrence drawer (`show`, `mark_paid`, `skip`,
//! `reopen`, `snooze`, `override_amount`). The shared request helpers here (the feature guard, the
//! family-scoped lookups, the redirects that answer HTML or a Turbo Stream) are also used by
//! `web::allocations`.

pub mod controller;
mod labels;
pub mod picker;
pub mod views;

pub use picker::ScanLimit;

use axum::Router;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::db::Db;
use kernel::models::{RecurringAllocation, RecurringOccurrence, RecurringTransaction};
use uuid::Uuid;

use crate::engine::occurrence_generator::Clock;

/// Where bills live, the target of every mutation's redirect (`bills_path`).
pub(crate) const BILLS_PATH: &str = "/bills";

/// The recurring occurrence routes (`resources :recurring_occurrences`).
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/recurring_occurrences/{id}", get(controller::show))
        .route(
            "/recurring_occurrences/{id}/mark_paid",
            post(controller::mark_paid),
        )
        .route("/recurring_occurrences/{id}/skip", post(controller::skip))
        .route(
            "/recurring_occurrences/{id}/reopen",
            post(controller::reopen),
        )
        .route(
            "/recurring_occurrences/{id}/snooze",
            patch(controller::snooze),
        )
        .route(
            "/recurring_occurrences/{id}/override_amount",
            patch(controller::override_amount),
        )
}

/// `RecurringFeatureGuardable#ensure_recurring_enabled`: the preview gate first (with its alert),
/// then the family's switch (a plain redirect). `None` lets the request through.
pub(crate) fn recurring_guard(current: &CurrentUser, jar: SignedCookieJar) -> Option<Response> {
    if !current.user.preferences().preview_features_enabled() {
        let flash = Flash::alert(kernel::i18n::t("preview.not_enabled"));
        return Some((flash::set(jar, &flash), redirect("/")).into_response());
    }
    if current.family.recurring_transactions_disabled {
        return Some(redirect("/"));
    }
    None
}

/// The clock of the family's day (`Date.current` in the family's time zone).
pub(crate) fn family_clock(current: &CurrentUser) -> Clock {
    Clock {
        today: kernel::period::today_in(current.family.timezone.as_deref().unwrap_or("UTC")),
        now: Utc::now().naive_utc(),
    }
}

/// An occurrence of the current family (`Current.family.recurring_occurrences.find`).
pub(crate) async fn family_occurrence(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<RecurringOccurrence>> {
    sqlx::query_as("SELECT * FROM recurring_occurrences WHERE id = $1 AND family_id = $2")
        .bind(id)
        .bind(family_id)
        .fetch_optional(db)
        .await
}

/// The series of an occurrence.
pub(crate) async fn series_of(
    db: &Db,
    occurrence: &RecurringOccurrence,
) -> sqlx::Result<RecurringTransaction> {
    sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1")
        .bind(occurrence.recurring_transaction_id)
        .fetch_one(db)
        .await
}

/// An allocation whose occurrence belongs to the current family.
pub(crate) async fn family_allocation(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<RecurringAllocation>> {
    sqlx::query_as(
        "SELECT a.* FROM recurring_allocations a \
         JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         WHERE a.id = $1 AND o.family_id = $2",
    )
    .bind(id)
    .bind(family_id)
    .fetch_optional(db)
    .await
}

/// A `302` to `path`.
pub(crate) fn redirect(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

/// Whether the request accepts a Turbo Stream answer (Turbo's form submissions do).
pub(crate) fn accepts_turbo_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/vnd.turbo-stream.html"))
}

/// `turbo_stream.action(:redirect, path)`.
pub(crate) fn turbo_stream_redirect(path: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "text/vnd.turbo-stream.html")],
        format!("<turbo-stream action=\"redirect\" target=\"{path}\"></turbo-stream>"),
    )
        .into_response()
}

/// `redirect_after_action`: an HTML redirect, or a Turbo Stream redirect for a Turbo form, with the
/// flash left for the page it lands on.
pub(crate) fn redirect_with_flash(
    jar: SignedCookieJar,
    headers: &HeaderMap,
    target: &str,
    flash: &Flash,
) -> Response {
    let response = if accepts_turbo_stream(headers) {
        turbo_stream_redirect(target)
    } else {
        redirect(target)
    };
    (flash::set(jar, flash), response).into_response()
}

/// `safe_return_path(fallback:)`: the referring page when it is on this host, else `fallback`.
pub(crate) fn back_or(headers: &HeaderMap, fallback: &str) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    let referer = headers
        .get(header::REFERER)
        .and_then(|value| value.to_str().ok());
    if let (Some(host), Some(referer)) = (host, referer)
        && let Some(rest) = referer
            .strip_prefix("http://")
            .or_else(|| referer.strip_prefix("https://"))
        && let Some(path) = rest.strip_prefix(host)
        && path.starts_with('/')
    {
        return path.to_string();
    }
    fallback.to_string()
}

/// The page of a full (non-frame) request: the body inside the application layout, or the bare body
/// for a Turbo Frame request. The flash of the previous request shows on a full page only.
pub(crate) async fn page(
    state: &AppState,
    current: &CurrentUser,
    jar: SignedCookieJar,
    path: &str,
    body: ui::html::Html,
) -> Response {
    page_with_drawer(state, current, jar, path, body, None).await
}

/// `page`, with the layout's drawer frame loading `drawer_src` on arrival (`@drawer_src`).
pub(crate) async fn page_with_drawer(
    state: &AppState,
    current: &CurrentUser,
    jar: SignedCookieJar,
    path: &str,
    body: ui::html::Html,
    drawer_src: Option<String>,
) -> Response {
    if ui::context::turbo_frame_request_id().is_some() {
        return (jar, HtmlResponse(body.0)).into_response();
    }
    let (jar, notice) = flash::take(jar);
    let layout = ui::layouts::Layout::for_request(state, current)
        .await
        .path(path)
        .flash(&notice);
    let mut page = ui::layouts::Page::new(body);
    page.drawer_src = drawer_src;
    let html = layout.application(&page);
    (jar, HtmlResponse(html.0)).into_response()
}
