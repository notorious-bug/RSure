//! `RecurringTransactionsController`: the settings page and the actions behind it (identify,
//! cleanup, settings, pause and resume, confirm, dismiss and delete). Each action answers HTML as
//! Sure's `respond_to` blocks do.
//!
//! Single user: `accessible_by`, `writable_by` and the sharing checks are dropped, so every series
//! of the family is reachable by its owner. Family scoping is kept on every read and write.

use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppError;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::db::Db;
use kernel::models::RecurringStatus;
use uuid::Uuid;

use super::http::{Fields, redirect_back_or_to, referer_path, settings_page};
use super::service;
use super::views::{self, IndexView};
use crate::engine::cleaner::Cleaner;
use crate::engine::occurrence_generator::Clock;
use crate::engine::pipeline::Pipeline;
use crate::engine::series_create;
use ui::html::Html;
use ui::i18n::{t, t_with};

const RECURRING_PATH: &str = "/recurring_transactions";
const BILLS_PATH: &str = "/bills";

/// A failure the handler cannot answer with a page: a database or internal error.
fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> AppError {
    AppError(anyhow::Error::new(error))
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

/// Sure's `Date.current` and `Time.current` for this family.
fn clock_for(current: &CurrentUser) -> Clock {
    Clock {
        today: kernel::period::today_in(current.family.timezone.as_deref().unwrap_or("UTC")),
        now: Utc::now().naive_utc(),
    }
}

/// `ensure_recurring_enabled`: the preview gate (`require_preview_features!`, which flashes an alert
/// and sends the user to the home page), then the family's switch. `None` lets the request on.
fn ensure_recurring_enabled(current: &CurrentUser, jar: SignedCookieJar) -> Option<Response> {
    if !current.user.preferences().preview_features_enabled() {
        let jar = flash::set(jar, &Flash::alert(t("preview.not_enabled")));
        return Some((jar, super::http::redirect("/")).into_response());
    }
    if current.family.recurring_transactions_disabled {
        return Some(super::http::redirect("/"));
    }
    None
}

/// `set_recurring_transaction`: the series of the request, when it belongs to the family.
async fn owned_series(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
) -> Result<Option<kernel::models::RecurringTransaction>, AppError> {
    let row = series_create::load(db, id).await.map_err(internal)?;
    Ok(row.filter(|row| row.family_id == family_id))
}

/// `GET /recurring_transactions`: the settings page.
pub async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
) -> Result<Response, AppError> {
    let family_id = current.family.id;
    let locale = kernel::i18n::current_locale();
    let all = service::series_views(&state.db, family_id, &locale)
        .await
        .map_err(internal)?;

    let mut suggested: Vec<_> = all
        .into_iter()
        .filter(|view| view.row.status == RecurringStatus::Suggested)
        .collect();
    suggested.sort_by_key(|view| view.row.next_expected_date);
    let (income, bills): (Vec<_>, Vec<_>) = suggested
        .into_iter()
        .partition(|view| view.row.bill_type == kernel::models::BillType::Income);

    let disabled = current.family.recurring_transactions_disabled;
    let view = IndexView {
        disabled,
        preview: current.user.preferences().preview_features_enabled(),
        suggested_bills: bills,
        suggested_income: income,
    };
    let body: Html = views::index(&view);
    Ok(settings_page(
        &state,
        &current,
        jar,
        RECURRING_PATH,
        &t("recurring_transactions.title"),
        views::page_actions(disabled),
        body,
        StatusCode::OK,
    )
    .await)
}

/// `PATCH /recurring_transactions/update_settings`: the family's switch for recurring transactions.
pub async fn update_settings(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Form(fields): Form<Fields>,
) -> Result<Response, AppError> {
    let disabled = super::http::field(&fields, "recurring_transactions_disabled") == Some("true");
    sqlx::query("UPDATE families SET recurring_transactions_disabled = $2, updated_at = $3 WHERE id = $1")
        .bind(current.family.id)
        .bind(disabled)
        .bind(Utc::now().naive_utc())
        .execute(&state.db)
        .await
        .map_err(internal)?;

    let flash = Flash::notice(t("recurring_transactions.settings_updated"));
    Ok((flash::set(jar, &flash), super::http::redirect(RECURRING_PATH)).into_response())
}

/// `POST /recurring_transactions/identify`: runs detection over the family's transactions.
pub async fn identify(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let clock = clock_for(&current);
    // `None` means another run already holds the family lock.
    let result = Pipeline::new(&state.db, current.family.id, clock)
        .run_with_lock(true)
        .await
        .map_err(internal)?;
    let message = match result {
        None => t("recurring_transactions.identify_already_running"),
        Some(count) => t_with(
            "recurring_transactions.identified",
            &[("count", &count)],
        ),
    };
    Ok(redirect_back_or_to(jar, &headers, RECURRING_PATH, &Flash::notice(message)).into_response())
}

/// `POST /recurring_transactions/cleanup`: retires stale series.
pub async fn cleanup(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let clock = clock_for(&current);
    let count = Cleaner::new(&state.db, current.family.id, clock)
        .cleanup_stale_transactions()
        .await
        .map_err(internal)?;
    let message = t_with("recurring_transactions.cleaned_up", &[("count", &count)]);
    Ok(redirect_back_or_to(jar, &headers, RECURRING_PATH, &Flash::notice(message)).into_response())
}

/// `POST /recurring_transactions/:id/toggle_status`: pauses an active series, resumes any other.
pub async fn toggle_status(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let Some(row) = owned_series(&state.db, current.family.id, id).await? else {
        return Ok(not_found());
    };
    let clock = clock_for(&current);
    let message = if row.status == RecurringStatus::Active {
        series_create::mark_inactive(&state.db, clock, id)
            .await
            .map_err(internal)?;
        t("recurring_transactions.marked_inactive")
    } else {
        series_create::mark_active(&state.db, clock, id)
            .await
            .map_err(internal)?;
        t("recurring_transactions.marked_active")
    };
    Ok(redirect_back_or_to(jar, &headers, RECURRING_PATH, &Flash::notice(message)).into_response())
}

/// `POST /recurring_transactions/:id/confirm`: a detected bill becomes an active one.
pub async fn confirm(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    if let Some(response) = ensure_recurring_enabled(&current, jar.clone()) {
        return Ok(response);
    }
    let Some(row) = owned_series(&state.db, current.family.id, id).await? else {
        return Ok(not_found());
    };
    let clock = clock_for(&current);
    let income = row.bill_type == kernel::models::BillType::Income;
    series_create::update(&state.db, clock, id, |row| row.status = RecurringStatus::Active)
        .await
        .map_err(internal)?;

    let message = t(if income {
        "recurring_transactions.confirmed_income"
    } else {
        "recurring_transactions.confirmed"
    });
    Ok(redirect_back_or_to(jar, &headers, RECURRING_PATH, &Flash::notice(message)).into_response())
}

/// `POST /recurring_transactions/:id/dismiss`: tombstones a detected bill as `ended`, which the
/// identifier never suggests again.
pub async fn dismiss(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    if let Some(response) = ensure_recurring_enabled(&current, jar.clone()) {
        return Ok(response);
    }
    let Some(_) = owned_series(&state.db, current.family.id, id).await? else {
        return Ok(not_found());
    };
    series_create::update(&state.db, clock_for(&current), id, |row| {
        row.status = RecurringStatus::Ended
    })
    .await
    .map_err(internal)?;

    let message = t("recurring_transactions.dismissed");
    Ok(redirect_back_or_to(jar, &headers, RECURRING_PATH, &Flash::notice(message)).into_response())
}

/// `DELETE /recurring_transactions/:id`: a declared bill is deleted outright; a detected one is
/// tombstoned, so the next detection does not bring it back.
pub async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let Some(row) = owned_series(&state.db, current.family.id, id).await? else {
        return Ok(not_found());
    };
    let income = row.bill_type == kernel::models::BillType::Income;
    if row.manual {
        series_create::destroy(&state.db, id).await.map_err(internal)?;
    } else {
        series_create::update(&state.db, clock_for(&current), id, |row| {
            row.status = RecurringStatus::Ended
        })
        .await
        .map_err(internal)?;
    }

    let message = t(if income {
        "recurring_transactions.deleted_income"
    } else {
        "recurring_transactions.deleted"
    });
    let flash = Flash::notice(message);
    // Back to a visited /bills/:id would reopen, or 404 on, what was just removed.
    if referer_path(&headers).as_deref() == Some(&format!("{BILLS_PATH}/{id}")) {
        return Ok((flash::set(jar, &flash), super::http::redirect(BILLS_PATH)).into_response());
    }
    Ok(redirect_back_or_to(jar, &headers, BILLS_PATH, &flash).into_response())
}

/// `GET /recurring_transactions/new`: the add dialog (declared bill or income, or the picker).
pub async fn new(_current: CurrentUser) -> Response {
    not_yet_ported()
}

/// `POST /recurring_transactions`: creates a declared bill or income.
pub async fn create(_current: CurrentUser) -> Response {
    not_yet_ported()
}

/// `GET /recurring_transactions/:id/edit`: the edit dialog.
pub async fn edit(_current: CurrentUser) -> Response {
    not_yet_ported()
}

/// `PATCH /recurring_transactions/:id`: saves the edit dialog.
pub async fn update(_current: CurrentUser) -> Response {
    not_yet_ported()
}

fn not_yet_ported() -> Response {
    StatusCode::NOT_IMPLEMENTED.into_response()
}
