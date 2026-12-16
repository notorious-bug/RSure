//! The HTTP layer: one module per Sure controller (`BudgetsController`,
//! `BudgetCategoriesController`), plus what both share: finding the budget a request is about
//! and the page layouts.
//!
//! One household budget per month: Sure's `owner` param, the household/personal switcher and
//! the `BudgetOwnership` concern are not ported, and every `budget_owner_query` is empty.

pub mod budget_categories;
pub mod budgets;
pub mod nav;

use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum::routing::{get, post};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::NaiveDate;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash;
use kernel::models::Family;
use ui::html::Html;
use ui::layouts::{Layout, Page};

use crate::budget::{self, Budget};
use crate::family::FamilyInfo;
use crate::records;
use crate::rollover::shared_cache;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/budgets", get(budgets::index))
        .route("/budgets/picker", get(budgets::picker))
        .route(
            "/budgets/{month_year}",
            get(budgets::show).patch(budgets::update),
        )
        .route("/budgets/{month_year}/edit", get(budgets::edit))
        .route(
            "/budgets/{month_year}/copy_previous",
            post(budgets::copy_previous),
        )
        .route(
            "/budgets/{month_year}/budget_categories",
            get(budget_categories::index),
        )
        .route(
            "/budgets/{month_year}/budget_categories/move",
            post(budget_categories::move_money),
        )
        .route(
            "/budgets/{month_year}/budget_categories/{id}",
            get(budget_categories::show).patch(budget_categories::update),
        )
}

/// `Date.current` in the family's time zone.
pub fn family_today(family: &Family) -> NaiveDate {
    family.local_date(chrono::Utc::now())
}

pub fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> kernel::AppError {
    kernel::AppError(anyhow::Error::new(error))
}

pub fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

pub fn redirect(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

/// `budget_path(budget)`.
pub fn budget_path(month_year: &str) -> String {
    format!("/budgets/{month_year}")
}

/// `budget_budget_categories_path(budget)`.
pub fn budget_categories_path(month_year: &str) -> String {
    format!("/budgets/{month_year}/budget_categories")
}

/// `edit_budget_path(budget)`.
pub fn edit_budget_path(month_year: &str) -> String {
    format!("/budgets/{month_year}/edit")
}

/// `FamilyInfo` of the signed-in family as of today.
pub async fn family_info(
    state: &AppState,
    current: &CurrentUser,
) -> Result<FamilyInfo, kernel::AppError> {
    FamilyInfo::load(&state.db, current.family.id, family_today(&current.family))
        .await
        .map_err(internal)
}

/// `set_budget` / `resolve_budget`: the budget of the month `month_year` names, created when it
/// does not exist yet. `Err(404 response)` for a param Sure's `Date.strptime` refuses or a month
/// outside the valid range (`ActiveRecord::RecordNotFound`).
pub async fn resolve_budget(
    state: &AppState,
    current: &CurrentUser,
    month_year: &str,
) -> Result<Result<(FamilyInfo, Budget), Response>, kernel::AppError> {
    let family = family_info(state, current).await?;
    let Some(start_date) = budget::param_to_date(month_year, &family) else {
        return Ok(Err(not_found()));
    };
    match records::find_or_bootstrap(&state.db, &family, start_date, shared_cache())
        .await
        .map_err(internal)?
    {
        Some(budget) => Ok(Ok((family, budget))),
        None => Ok(Err(not_found())),
    }
}

/// The application layout around a page, with the flash the last response left.
pub async fn application_page(
    state: &AppState,
    current: &CurrentUser,
    jar: SignedCookieJar,
    path: &str,
    page: Page,
) -> Response {
    let (jar, notice) = flash::take(jar);
    let layout = Layout::for_request(state, current)
        .await
        .path(path)
        .flash(&notice);
    let html = layout.application(&page);
    (jar, HtmlResponse(html.0)).into_response()
}

/// The wizard layout around a page (`render layout: "wizard"`).
pub async fn wizard_page(
    state: &AppState,
    current: &CurrentUser,
    jar: SignedCookieJar,
    path: &str,
    page: Page,
    status: StatusCode,
) -> Response {
    let (jar, notice) = flash::take(jar);
    let layout = Layout::for_request(state, current)
        .await
        .path(path)
        .flash(&notice);
    let html = layout.wizard(&page);
    (jar, (status, HtmlResponse(html.0))).into_response()
}

/// An empty body for the pages that are not written yet.
pub fn todo_body() -> Html {
    Html::default()
}
