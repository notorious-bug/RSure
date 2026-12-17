//! `BudgetsController`: the budget page, its setup form, copying the previous month and the picker.

pub mod categories;
pub mod donut;
pub mod header;
pub mod page;
pub mod picker;
pub mod summary;

/// `web/budget_category_card.rs`, shared with the categories page.
#[path = "budget_category_card.rs"]
pub mod budget_category_card;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppError;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use rust_decimal::Decimal;
use serde::Deserialize;
use ui::i18n::{t, t_with};
use ui::layouts::Page;

use crate::budget::Budget;
use crate::family::FamilyInfo;
use crate::records::{self, BudgetAmounts};
use crate::rollover::shared_cache;
use crate::web::budgets::categories::load_medians;
use crate::web::budgets::page::ShowParts;
use crate::web::budgets::summary::load_category_totals;
use crate::web::nav::budget_nav;
use crate::web::{
    application_page, budget_categories_path, budget_path, edit_budget_path, family_info, internal,
    not_found, redirect, resolve_budget, wizard_page,
};

/// `Budget.current` month, as the index sends the user to it.
pub async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Response, AppError> {
    let family = family_info(&state, &current).await?;
    match records::find_or_bootstrap(&state.db, &family, family.today, shared_cache())
        .await
        .map_err(internal)?
    {
        Some(budget) => Ok(redirect(&budget_path(&budget.to_param()))),
        None => Ok(not_found()),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct ShowQuery {
    tab: Option<String>,
    filter: Option<String>,
}

pub async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(month_year): Path<String>,
    Query(query): Query<ShowQuery>,
) -> Result<Response, AppError> {
    let (family, mut budget) = match resolve_budget(&state, &current, &month_year).await? {
        Ok(found) => found,
        Err(response) => return Ok(response),
    };
    let source_name = source_budget_name(&state, &family, &budget).await?;
    budget
        .load_bills_reserved(&state.db)
        .await
        .map_err(internal)?;
    let totals = load_category_totals(&budget).await.map_err(internal)?;
    let medians = load_medians(&budget).await.map_err(internal)?;
    let cash = if current.user.preferences().preview_features_enabled() {
        Some(budget.cash_panel(&state.db).await.map_err(internal)?)
    } else {
        None
    };
    let tab = query
        .tab
        .as_deref()
        .filter(|tab| !tab.is_empty())
        .unwrap_or("budgeted");
    let parts = ShowParts {
        source_name,
        totals: &totals,
        cash: cash.as_ref(),
        tab,
        filter: query.filter.as_deref(),
        medians: &medians,
    };
    let body = page::show_body(&budget, &parts);
    let home = t("breadcrumbs.home");
    let budgets = t("breadcrumbs.budgets");
    let page = Page::new(body).breadcrumbs(&[(home.as_str(), Some("/")), (budgets.as_str(), None)]);
    let path = budget_path(&budget.to_param());
    Ok(application_page(&state, &current, jar, &path, page).await)
}

/// `@source_budget`: the latest set-up budget before this one, when this one is not set up yet.
async fn source_budget_name(
    state: &AppState,
    family: &FamilyInfo,
    budget: &Budget,
) -> Result<Option<String>, AppError> {
    if budget.initialized() {
        return Ok(None);
    }
    let Some(source) = records::most_recent_initialized_budget(&state.db, &budget.row)
        .await
        .map_err(internal)?
    else {
        return Ok(None);
    };
    let loaded = Budget::load(&state.db, family, source.id)
        .await
        .map_err(internal)?;
    Ok(Some(loaded.name()))
}

pub async fn edit(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(month_year): Path<String>,
) -> Result<Response, AppError> {
    let (_family, budget) = match resolve_budget(&state, &current, &month_year).await? {
        Ok(found) => found,
        Err(response) => return Ok(response),
    };
    let param = budget.to_param();
    let estimated_income = budget.estimated_income().await.map_err(internal)?;
    let estimated_spending = budget.estimated_spending().await.map_err(internal)?;
    let edit_path = edit_budget_path(&param);
    let mut page = Page::new(page::edit_body(
        &budget,
        estimated_income,
        estimated_spending,
    ));
    page.header_nav = budget_nav(&budget, &edit_path);
    page.previous_path = Some(budget_path(&param));
    page.cancel_path = Some(budget_path(&param));
    Ok(wizard_page(&state, &current, jar, &edit_path, page, StatusCode::OK).await)
}

/// The setup form's fields. A key left out leaves the amount alone; a blank one clears it.
#[derive(Debug, Default, Deserialize)]
pub struct BudgetForm {
    #[serde(rename = "budget[budgeted_spending]")]
    budgeted_spending: Option<String>,
    #[serde(rename = "budget[expected_income]")]
    expected_income: Option<String>,
}

pub async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(month_year): Path<String>,
    axum::Form(form): axum::Form<BudgetForm>,
) -> Result<Response, AppError> {
    let (_family, budget) = match resolve_budget(&state, &current, &month_year).await? {
        Ok(found) => found,
        Err(response) => return Ok(response),
    };
    // `params.require(:budget)`: a request without the budget hash is a bad request.
    if form.budgeted_spending.is_none() && form.expected_income.is_none() {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    }
    let amounts = BudgetAmounts {
        budgeted_spending: form.budgeted_spending.as_deref().map(amount),
        expected_income: form.expected_income.as_deref().map(amount),
    };
    records::update_amounts(&state.db, budget.id, &amounts)
        .await
        .map_err(internal)?;
    Ok(redirect(&budget_categories_path(&budget.to_param())))
}

/// A submitted amount: blank is no amount, anything else is read as a decimal.
fn amount(value: &str) -> Option<Decimal> {
    value.trim().parse().ok()
}

pub async fn copy_previous(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(month_year): Path<String>,
) -> Result<Response, AppError> {
    let (family, budget) = match resolve_budget(&state, &current, &month_year).await? {
        Ok(found) => found,
        Err(response) => return Ok(response),
    };
    let path = budget_path(&budget.to_param());
    if budget.initialized() {
        let jar = flash::set(
            jar,
            &Flash::alert(t("budgets.copy_previous.already_initialized")),
        );
        return Ok((jar, redirect(&path)).into_response());
    }
    let Some(source) = records::most_recent_initialized_budget(&state.db, &budget.row)
        .await
        .map_err(internal)?
    else {
        let jar = flash::set(jar, &Flash::alert(t("budgets.copy_previous.no_source")));
        return Ok((jar, redirect(&path)).into_response());
    };
    records::copy_from(&state.db, &family, shared_cache(), budget.id, source.id)
        .await
        .map_err(internal)?;
    let source_budget = Budget::load(&state.db, &family, source.id)
        .await
        .map_err(internal)?;
    let notice = t_with(
        "budgets.copy_previous.success",
        &[("source_name", &source_budget.name())],
    );
    let jar = flash::set(jar, &Flash::notice(notice));
    Ok((jar, redirect(&budget_categories_path(&budget.to_param()))).into_response())
}

#[derive(Debug, Default, Deserialize)]
pub struct PickerQuery {
    year: Option<String>,
}

/// `picker`: the year's months, as a frame for the header popover.
pub async fn picker(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(query): Query<PickerQuery>,
) -> Result<Response, AppError> {
    let family = family_info(&state, &current).await?;
    // `params[:year].to_i`: a missing or unreadable year is 0, as Ruby reads it.
    let year = query.year.as_deref().map_or(0, ruby_to_i);
    Ok((
        StatusCode::OK,
        HtmlResponse(picker::picker(&family, year).0),
    )
        .into_response())
}

/// Ruby's `String#to_i`: the leading integer of the text, 0 when there is none.
fn ruby_to_i(text: &str) -> i32 {
    let text = text.trim_start();
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<i32>().map_or(0, |year| sign * year)
}
