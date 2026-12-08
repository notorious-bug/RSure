//! HTTP handlers for the account forms. The field names are Sure's (`account[name]`, …), so the
//! copied templates and any browser bookmarks keep working.

use axum::extract::{Form, Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use kernel::AppState;
use kernel::auth::{CurrentUser, csrf};
use kernel::models::AccountableType;
use uuid::Uuid;

use crate::accounts;
use crate::service::{self, NewAccount};

/// The submitted form, as ordered pairs: nested keys such as `account[accountable_attributes][x]`
/// stay as they were sent.
pub type Fields = Vec<(String, String)>;

fn field<'a>(fields: &'a Fields, key: &str) -> Option<&'a str> {
    fields
        .iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// `account[<name>]`.
fn account_field<'a>(fields: &'a Fields, name: &str) -> Option<&'a str> {
    field(fields, &format!("account[{name}]"))
}

fn non_blank(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// The account from the submitted fields; `Err` names what is missing.
fn new_account(
    fields: &Fields,
    family_currency: Option<&str>,
) -> Result<NewAccount, service::Invalid> {
    let (name, balance) = service::validate(
        account_field(fields, "name"),
        account_field(fields, "balance"),
    )?;
    Ok(NewAccount {
        name,
        balance,
        currency: non_blank(account_field(fields, "currency"))
            .or_else(|| family_currency.map(str::to_string))
            .unwrap_or_else(|| "USD".to_string()),
        opening_balance_date: non_blank(account_field(fields, "opening_balance_date"))
            .and_then(|d| chrono::NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok()),
        subtype: non_blank(field(fields, "account[accountable_attributes][subtype]")),
        notes: non_blank(account_field(fields, "notes")),
        institution_name: non_blank(account_field(fields, "institution_name")),
        institution_domain: non_blank(account_field(fields, "institution_domain")),
        exclude_from_reports: account_field(fields, "exclude_from_reports") == Some("1"),
    })
}

/// Whether the form carries the session's authenticity token (Rails' `protect_from_forgery`).
fn token_is_valid(state: &AppState, current: &CurrentUser, fields: &Fields) -> bool {
    field(fields, csrf::FORM_FIELD)
        .is_some_and(|token| csrf::valid(&state.config.secret_key_base, current.session.id, token))
}

fn redirect(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

async fn create_of(
    state: AppState,
    current: CurrentUser,
    kind: AccountableType,
    fields: Fields,
) -> Result<Response, kernel::AppError> {
    if !token_is_valid(&state, &current, &fields) {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response());
    }
    let input = match new_account(&fields, current.family.currency.as_deref()) {
        Ok(input) => input,
        Err(_) => return Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response()),
    };
    let account_id =
        service::create_account(&state, current.user.id, &current.family, kind, input).await?;
    Ok(redirect(&format!("/accounts/{account_id}")))
}

pub async fn create_depository(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    create_of(state, current, AccountableType::Depository, fields).await
}

pub async fn create_credit_card(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    create_of(state, current, AccountableType::CreditCard, fields).await
}

pub async fn create_vehicle(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    create_of(state, current, AccountableType::Vehicle, fields).await
}

pub async fn create_other_asset(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    create_of(state, current, AccountableType::OtherAsset, fields).await
}

pub async fn create_other_liability(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    create_of(state, current, AccountableType::OtherLiability, fields).await
}

/// `PATCH /accounts/:id/toggle_exclude_from_reports`, then back to the account list.
pub async fn toggle_exclude_from_reports(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    if !token_is_valid(&state, &current, &fields) {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response());
    }
    if service::toggle_exclude_from_reports(&state.db, current.family.id, id).await? {
        Ok(redirect("/accounts"))
    } else {
        Ok(StatusCode::NOT_FOUND.into_response())
    }
}

/// `PATCH /accounts/:id/toggle_active`, then back to the account list.
pub async fn toggle_active(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    if !token_is_valid(&state, &current, &fields) {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response());
    }
    if service::toggle_active(&state.db, current.family.id, id).await? {
        Ok(redirect("/accounts"))
    } else {
        Ok(StatusCode::NOT_FOUND.into_response())
    }
}

/// `POST /accounts/:id/sync`: requests the account's balance recalculation, then back to its page.
pub async fn sync(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    if !token_is_valid(&state, &current, &fields) {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response());
    }
    if accounts::find_for_family(&state.db, current.family.id, id)
        .await?
        .is_none()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    kernel::sync::request(&state.db, id, None).await?;
    Ok(redirect(&format!("/accounts/{id}")))
}
