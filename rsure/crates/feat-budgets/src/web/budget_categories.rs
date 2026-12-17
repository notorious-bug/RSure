//! `BudgetCategoriesController`: the allocation wizard, the category drawer and the two writes
//! that change allocations (`update`, `move`). Every action resolves the month's budget first, as
//! `set_budget` does.

pub mod turbo;
pub mod views;

use std::collections::HashMap;

use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppError;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::db::Db;
use kernel::i18n::t;
use kernel::models::Role;
use rust_decimal::Decimal;
use sqlx::FromRow;
use ui::html::Html;
use ui::layouts::{Layout, Page};
use uuid::Uuid;

use crate::budget::Budget;
use crate::budget_category::{self as bc_model, BudgetCategory, MoveError, uncategorized_id};
use crate::rollover::{RolloverCalculator, shared_cache};
use crate::web::nav;
use crate::web::{
    application_page, budget_categories_path, budget_path, edit_budget_path, internal, not_found,
    redirect, resolve_budget, wizard_page,
};
use views::{RecentTransaction, Stats};

/// The `index` page: the wizard that edits every line's allocation.
pub async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(month_year): Path<String>,
) -> Result<Response, AppError> {
    let (family, budget) = match resolve_budget(&state, &current, &month_year).await? {
        Ok(found) => found,
        Err(response) => return Ok(response),
    };
    let stats = Stats::load(&budget).await.map_err(internal)?;
    let body = index_body(&state, &current, &family, &budget, &stats).await?;
    let path = budget_categories_path(&month_year);
    Ok(wizard_page(
        &state,
        &current,
        jar,
        &path,
        wizard_document(&budget, body),
        StatusCode::OK,
    )
    .await)
}

/// The category drawer: one line's figures and its newest transactions. The Uncategorized line
/// is addressed by its synthetic id.
pub async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path((month_year, id)): Path<(String, String)>,
) -> Result<Response, AppError> {
    let (_family, budget) = match resolve_budget(&state, &current, &month_year).await? {
        Ok(found) => found,
        Err(response) => return Ok(response),
    };
    let Ok(id) = Uuid::parse_str(&id) else {
        return Ok(not_found());
    };
    let db = &state.db;
    let (line, recent) = if id == uncategorized_id() {
        let line = budget.uncategorized_view();
        let recent = recent_transactions(db, &budget, None, true)
            .await
            .map_err(internal)?;
        (line, recent)
    } else {
        let Some(line) = budget.category_view(id) else {
            return Ok(not_found());
        };
        let recent = recent_transactions(db, &budget, line.category_id, false)
            .await
            .map_err(internal)?;
        (line, recent)
    };
    let stats = Stats::load(&budget).await.map_err(internal)?;
    let body = views::show_body(&budget, line, &stats, &recent);
    let path = format!("/budgets/{month_year}/budget_categories/{id}");
    let budgets_crumb = t("breadcrumbs.budgets");
    let page = Page::new(body).breadcrumbs(&[
        ("Home", Some("/")),
        (budgets_crumb.as_str(), Some("/budgets")),
    ]);
    if ui::context::turbo_frame_request_id().is_some() {
        return Ok(HtmlResponse(page.body.0).into_response());
    }
    Ok(application_page(&state, &current, jar, &path, page).await)
}

/// The category's newest three transactions among the budget's reportable ones, newest first and
/// then largest. `category_id` `None` with `uncategorized` set selects the lines without a
/// category; otherwise the category and its direct subcategories.
async fn recent_transactions(
    db: &Db,
    budget: &Budget,
    category_id: Option<Uuid>,
    uncategorized: bool,
) -> sqlx::Result<Vec<RecentTransaction>> {
    let ids = budget.reportable_transactions().await?;
    let rows: Vec<RecentRow> = if uncategorized {
        sqlx::query_as(
            "SELECT e.name, e.date, e.amount, e.currency FROM transactions t \
             JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = t.id \
             WHERE t.id = ANY($1) AND t.category_id IS NULL \
             ORDER BY e.date DESC, ABS(e.amount) DESC LIMIT 3",
        )
        .bind(&ids)
        .fetch_all(db)
        .await?
    } else {
        sqlx::query_as(
            "SELECT e.name, e.date, e.amount, e.currency FROM transactions t \
             JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = t.id \
             LEFT JOIN categories c ON c.id = t.category_id \
             WHERE t.id = ANY($1) AND (c.id = $2 OR c.parent_id = $2) \
             ORDER BY e.date DESC, ABS(e.amount) DESC LIMIT 3",
        )
        .bind(&ids)
        .bind(category_id)
        .fetch_all(db)
        .await?
    };
    Ok(rows.into_iter().map(RecentTransaction::from).collect())
}

#[derive(FromRow)]
struct RecentRow {
    name: String,
    date: chrono::NaiveDate,
    amount: Decimal,
    currency: String,
}

impl From<RecentRow> for RecentTransaction {
    fn from(row: RecentRow) -> Self {
        RecentTransaction {
            name: row.name,
            date: row.date,
            amount: row.amount,
            currency: row.currency,
        }
    }
}

/// `update`: sets a line's rollover choice and allocation, then rebuilds the rollover chain. A
/// turbo-stream request gets the regions the change touches; a plain one goes back to the wizard.
pub async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path((month_year, id)): Path<(String, String)>,
    Form(fields): Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let (family, budget) = match resolve_budget(&state, &current, &month_year).await? {
        Ok(found) => found,
        Err(response) => return Ok(response),
    };
    let Some(id) = parse_id(&id) else {
        return Ok(not_found());
    };
    if !budget.categories.iter().any(|line| line.id == id) {
        return Ok(not_found());
    }
    if let Err(response) = require_scope(&fields, "budget_category") {
        return Ok(response);
    }

    let db = &state.db;
    if let Some(enabled) = fields
        .get("budget_category[rollover_enabled]")
        .and_then(|value| boolean_param(value))
    {
        bc_model::set_rollover_enabled(db, id, enabled)
            .await
            .map_err(internal)?;
        // A month opened before the choice was made has nothing to inherit; the choice carries
        // forward from here.
        if let Some(line) = BudgetCategory::find(db, id).await.map_err(internal)? {
            bc_model::propagate_rollover_choice_forward(db, &line)
                .await
                .map_err(internal)?;
        }
    }
    bc_model::update_budgeted_spending(
        db,
        id,
        decimal_param(fields.get("budget_category[budgeted_spending]")),
    )
    .await
    .map_err(internal)?;
    RolloverCalculator::new(&family, shared_cache())
        .recompute(db)
        .await
        .map_err(internal)?;
    let budget = budget.reload(db).await.map_err(internal)?;

    if wants_turbo_stream(&headers) {
        let stats = Stats::load(&budget).await.map_err(internal)?;
        let Some(line) = budget.category_view(id) else {
            return Ok(not_found());
        };
        let body = turbo::update_stream(&budget, &stats, line);
        return Ok(turbo_stream(StatusCode::OK, body));
    }
    Ok(redirect(&budget_categories_path(&budget.to_param())))
}

/// `move`: shifts allocation from one line to another in one step. The rollover chain is rebuilt
/// once, after the move has committed.
pub async fn move_money(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(month_year): Path<String>,
    Form(fields): Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let (family, budget) = match resolve_budget(&state, &current, &month_year).await? {
        Ok(found) => found,
        Err(response) => return Ok(response),
    };
    if let Err(response) = require_scope(&fields, "budget_category_move") {
        return Ok(response);
    }
    let from_id = fields.get("from_id").and_then(|value| parse_id(value));
    let to_id = fields.get("to_id").and_then(|value| parse_id(value));
    let (Some(from_id), Some(to_id)) = (from_id, to_id) else {
        return Ok(not_found());
    };
    let (Some(from), Some(to)) = (
        budget.categories.iter().find(|line| line.id == from_id),
        budget.categories.iter().find(|line| line.id == to_id),
    ) else {
        return Ok(not_found());
    };
    let amount = decimal_param(fields.get("budget_category_move[amount]"));
    let db = &state.db;
    let path = format!("/budgets/{month_year}/budget_categories/move");

    match bc_model::move_allocation(db, from, to, amount).await {
        Ok(()) => {
            RolloverCalculator::new(&family, shared_cache())
                .recompute(db)
                .await
                .map_err(internal)?;
            let budget = budget.reload(db).await.map_err(internal)?;
            let flash = Flash::notice(t("budget_categories.move.success"));
            if wants_turbo_stream(&headers) {
                let stats = Stats::load(&budget).await.map_err(internal)?;
                let (Some(from), Some(to)) =
                    (budget.category_view(from_id), budget.category_view(to_id))
                else {
                    return Ok(not_found());
                };
                let body = turbo::move_stream(&budget, &stats, &flash, from, to);
                return Ok(turbo_stream(StatusCode::OK, body));
            }
            let jar = flash::set(jar, &flash);
            Ok((jar, redirect(&budget_categories_path(&budget.to_param()))).into_response())
        }
        Err(MoveError::Invalid { message, .. }) => {
            let alert = Flash::alert(message);
            if wants_turbo_stream(&headers) {
                return Ok(turbo_stream(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    turbo::flash_items(&alert),
                ));
            }
            let stats = Stats::load(&budget).await.map_err(internal)?;
            let body = index_body(&state, &current, &family, &budget, &stats).await?;
            let page = wizard_document(&budget, body);
            let layout = Layout::for_request(&state, &current)
                .await
                .path(&path)
                .flash(&alert);
            let html = layout.wizard(&page);
            Ok((StatusCode::UNPROCESSABLE_ENTITY, HtmlResponse(html.0)).into_response())
        }
        Err(MoveError::Database(error)) => Err(internal(error)),
    }
}

/// The wizard body with its loaded figures: whether the family has categories at all, and the
/// rules that decide whether it may create them.
async fn index_body(
    state: &AppState,
    current: &CurrentUser,
    family: &crate::family::FamilyInfo,
    budget: &Budget,
    stats: &Stats,
) -> Result<Html, AppError> {
    let has_categories: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM categories WHERE family_id = $1)")
            .bind(family.id)
            .fetch_one(&state.db)
            .await
            .map_err(internal)?;
    Ok(views::index_body(
        budget,
        stats,
        has_categories,
        current.family.categories_locked,
        current.user.role == Role::Guest,
    ))
}

/// The page around the wizard body: its header nav, and the back and cancel links.
fn wizard_document(budget: &Budget, body: Html) -> Page {
    let month = budget.to_param();
    let mut page = Page::new(body);
    page.header_nav = nav::budget_nav(budget, &format!("/budgets/{month}/budget_categories"));
    page.previous_path = Some(edit_budget_path(&month));
    page.cancel_path = Some(budget_path(&month));
    page
}

/// A `text/vnd.turbo-stream.html` response.
fn turbo_stream(status: StatusCode, body: String) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/vnd.turbo-stream.html")],
        body,
    )
        .into_response()
}

/// Whether the request takes a Turbo Stream answer (Turbo's form submissions do).
fn wants_turbo_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/vnd.turbo-stream.html"))
}

fn parse_id(raw: &str) -> Option<Uuid> {
    Uuid::parse_str(raw).ok()
}

/// `params.require(scope)`: a request without the scope's fields is malformed.
fn require_scope(fields: &HashMap<String, String>, scope: &str) -> Result<(), Response> {
    let prefix = format!("{scope}[");
    if fields.keys().any(|key| key.starts_with(&prefix)) {
        Ok(())
    } else {
        Err(StatusCode::BAD_REQUEST.into_response())
    }
}

/// A submitted figure as `to_d` reads it: blank or unreadable is zero.
fn decimal_param(value: Option<&String>) -> Decimal {
    value
        .and_then(|value| value.trim().parse::<Decimal>().ok())
        .unwrap_or(Decimal::ZERO)
}

/// `ActiveModel::Type::Boolean` cast of a submitted flag: blank is no choice at all.
fn boolean_param(value: &str) -> Option<bool> {
    match value {
        "" => None,
        "0" | "f" | "F" | "false" | "FALSE" | "off" | "OFF" => Some(false),
        _ => Some(true),
    }
}
