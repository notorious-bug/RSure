//! HTTP handlers for the account forms. The field names are Sure's (`account[name]`, …), so the
//! copied templates and any browser bookmarks keep working.

use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use kernel::AppState;
use kernel::auth::flash::{self, Flash};
use kernel::auth::{CurrentUser, cookie_key};
use kernel::models::{AccountableType, User};
use serde_json::Value;
use ui::i18n::t;
use uuid::Uuid;

use crate::accounts;
use crate::credit_card_form::CardFormValues;
use crate::credit_card_input::{RawCard, StoredCard};
use crate::credit_card_statement::DAY_COUNT_BASES;
use crate::decimal_input;
use crate::forms::{self, FormValues};
use crate::index;
use crate::return_to;
use crate::service::{self, Invalid, NewAccount};
use crate::turbo;
use crate::update::{
    self, AccountEdit, CreditCardColumns, PropertyColumns, PurchaseEdit, VehicleColumns,
    VehicleEdit,
};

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

/// The subtype the form names: the accountable's own field, or the top-level `account[subtype]`
/// that Sure's `account_params` also permits. The nested value wins, as Sure applies
/// `accountable_attributes` last.
fn subtype(fields: &Fields) -> Option<String> {
    non_blank(field(fields, "account[accountable_attributes][subtype]"))
        .or_else(|| non_blank(account_field(fields, "subtype")))
}

/// The form's values as submitted, to show again after a refused submit.
pub fn values_from(fields: &Fields) -> FormValues {
    let text = |name: &str| account_field(fields, name).unwrap_or_default().to_string();
    FormValues {
        // A refused submit shows the form as typed; the page's own return_to is not in its query.
        return_to: String::new(),
        name: text("name"),
        balance: text("balance"),
        opening_balance_date: text("opening_balance_date"),
        subtype: subtype(fields).unwrap_or_default(),
        institution_name: text("institution_name"),
        institution_domain: text("institution_domain"),
        notes: text("notes"),
        exclude_from_reports: account_field(fields, "exclude_from_reports") == Some("1"),
        year_built: accountable_field(fields, "year_built")
            .unwrap_or_default()
            .to_string(),
        area_value: accountable_field(fields, "area_value")
            .unwrap_or_default()
            .to_string(),
        area_unit: accountable_field(fields, "area_unit")
            .unwrap_or_default()
            .to_string(),
        make: accountable_field(fields, "make")
            .unwrap_or_default()
            .to_string(),
        model: accountable_field(fields, "model")
            .unwrap_or_default()
            .to_string(),
        year: accountable_field(fields, "year")
            .unwrap_or_default()
            .to_string(),
        mileage_value: accountable_field(fields, "mileage_value")
            .unwrap_or_default()
            .to_string(),
        mileage_unit: accountable_field(fields, "mileage_unit")
            .unwrap_or_default()
            .to_string(),
        purchase_price: accountable_field(fields, "initial_balance")
            .unwrap_or_default()
            .to_string(),
        purchase_price_shown: accountable_field(fields, "initial_balance_shown")
            .unwrap_or_default()
            .to_string(),
        purchase_date: accountable_field(fields, "purchase_date")
            .unwrap_or_default()
            .to_string(),
        // The investments crate sets its own fields on the values it re-renders.
        investment: None,
        loan_section: None,
        card: submitted_card(fields),
    }
}

/// The card fields as submitted, or `None` when the submit carries none of them.
fn submitted_card(fields: &Fields) -> Option<CardFormValues> {
    const NAMES: [&str; 14] = [
        "available_credit",
        "credit_limit",
        "minimum_payment",
        "minimum_payment_percent",
        "minimum_payment_floor",
        "apr",
        "intro_apr_expires_on",
        "after_intro_apr",
        "annual_fee",
        "expiration_date",
        "statement_close_day",
        "due_day",
        "due_days_after_close",
        "day_count_convention",
    ];
    NAMES
        .iter()
        .any(|name| accountable_field(fields, name).is_some())
        .then(|| {
            let text = |name: &str| {
                accountable_field(fields, name)
                    .unwrap_or_default()
                    .to_string()
            };
            CardFormValues {
                available_credit: text("available_credit"),
                credit_limit: text("credit_limit"),
                minimum_payment: text("minimum_payment"),
                minimum_payment_percent: text("minimum_payment_percent"),
                minimum_payment_floor: text("minimum_payment_floor"),
                apr: text("apr"),
                intro_apr_saved: !text("intro_apr_expires_on").is_empty(),
                intro_apr_expires_on: text("intro_apr_expires_on"),
                after_intro_apr: text("after_intro_apr"),
                annual_fee: text("annual_fee"),
                expiration_date: text("expiration_date"),
                statement_close_day: text("statement_close_day"),
                due_day: text("due_day"),
                due_days_after_close: text("due_days_after_close"),
                day_count_convention: text("day_count_convention"),
            }
        })
}

/// `account[accountable_attributes][<name>]`, the properties' own fields.
fn accountable_field<'a>(fields: &'a Fields, name: &str) -> Option<&'a str> {
    field(fields, &format!("account[accountable_attributes][{name}]"))
}

/// A property's own columns from the submitted fields.
fn property_columns(fields: &Fields) -> PropertyColumns {
    PropertyColumns {
        year_built: non_blank(accountable_field(fields, "year_built")).and_then(|v| v.parse().ok()),
        area_value: non_blank(accountable_field(fields, "area_value")).and_then(|v| v.parse().ok()),
        area_unit: non_blank(accountable_field(fields, "area_unit")),
    }
}

fn decimal_field(fields: &Fields, name: &str) -> Option<rust_decimal::Decimal> {
    non_blank(accountable_field(fields, name)).and_then(|v| v.parse().ok())
}

fn date_field(fields: &Fields, name: &str) -> Option<chrono::NaiveDate> {
    non_blank(accountable_field(fields, name))
        .and_then(|d| chrono::NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok())
}

/// A vehicle's own columns. The mileage unit defaults to miles, as Sure's does.
fn vehicle_columns(fields: &Fields) -> VehicleColumns {
    VehicleColumns {
        make: non_blank(accountable_field(fields, "make")),
        model: non_blank(accountable_field(fields, "model")),
        year: non_blank(accountable_field(fields, "year")).and_then(|v| v.parse().ok()),
        mileage_value: non_blank(accountable_field(fields, "mileage_value"))
            .and_then(|v| v.parse().ok()),
        mileage_unit: Some(
            non_blank(accountable_field(fields, "mileage_unit"))
                .unwrap_or_else(|| "mi".to_string()),
        ),
    }
}

/// A vehicle's purchase fields: the price (and the price the form showed) and the date.
fn purchase_edit(fields: &Fields) -> PurchaseEdit {
    PurchaseEdit {
        price: decimal_field(fields, "initial_balance"),
        price_shown: decimal_field(fields, "initial_balance_shown"),
        date: date_field(fields, "purchase_date"),
    }
}

/// The submitted card fields, blank ones left out.
fn raw_card(fields: &Fields) -> RawCard {
    let get = |name: &str| non_blank(accountable_field(fields, name));
    RawCard {
        available_credit: get("available_credit"),
        credit_limit: get("credit_limit"),
        minimum_payment: get("minimum_payment"),
        minimum_payment_percent: get("minimum_payment_percent"),
        minimum_payment_floor: get("minimum_payment_floor"),
        apr: get("apr"),
        intro_apr_expires_on: get("intro_apr_expires_on"),
        after_intro_apr: get("after_intro_apr"),
        annual_fee: get("annual_fee"),
        expiration_date: get("expiration_date"),
        statement_close_day: get("statement_close_day"),
        due_day: get("due_day"),
        due_days_after_close: get("due_days_after_close"),
        // Unlike the others, a blank interest basis is refused rather than cleared.
        day_count_convention: accountable_field(fields, "day_count_convention")
            .map(|value| value.trim().to_string()),
    }
}

/// A card's own columns from the submitted fields, or the first validation they fail.
/// `previous` is the card as stored, for one being edited.
fn credit_card_columns(
    fields: &Fields,
    previous: Option<&StoredCard>,
) -> Result<CreditCardColumns, String> {
    raw_card(fields).columns(previous)
}

/// The account from the submitted fields; `Err` names what is missing.
pub fn new_account(
    fields: &Fields,
    family_currency: Option<&str>,
    kind: AccountableType,
    draft: bool,
) -> Result<NewAccount, Invalid> {
    // A draft takes its balance from the value step, so the form may leave the balance out.
    let (name, balance) = service::validate(
        account_field(fields, "name"),
        account_field(fields, "balance").or(draft.then_some("0")),
    )?;
    let credit_card = (kind == AccountableType::CreditCard)
        .then(|| credit_card_columns(fields, None))
        .transpose()
        .map_err(Invalid::StatementDay)?;
    Ok(NewAccount {
        name,
        balance: if draft {
            rust_decimal::Decimal::ZERO
        } else {
            balance
        },
        draft,
        currency: non_blank(account_field(fields, "currency"))
            .or_else(|| family_currency.map(str::to_string))
            .unwrap_or_else(|| "USD".to_string()),
        opening_balance_date: non_blank(account_field(fields, "opening_balance_date"))
            .and_then(|d| chrono::NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok()),
        subtype: subtype(fields),
        notes: non_blank(account_field(fields, "notes")),
        institution_name: non_blank(account_field(fields, "institution_name")),
        institution_domain: non_blank(account_field(fields, "institution_domain")),
        exclude_from_reports: account_field(fields, "exclude_from_reports") == Some("1"),
        property: (kind == AccountableType::Property).then(|| property_columns(fields)),
        vehicle: (kind == AccountableType::Vehicle).then(|| vehicle_columns(fields)),
        credit_card,
        purchase_price: decimal_field(fields, "initial_balance")
            .filter(|_| kind == AccountableType::Vehicle),
    })
}

pub fn invalid_message(error: &Invalid) -> String {
    match error {
        Invalid::NameBlank => service::blank_message("Name"),
        Invalid::BalanceMissing => service::blank_message("Balance"),
        Invalid::StatementDay(message)
        | Invalid::PurchaseDate(message)
        | Invalid::Accountable(message) => message.clone(),
    }
}

/// The signed cookie jar of the request, for the flash.
pub fn cookies(headers: &HeaderMap, state: &AppState) -> SignedCookieJar {
    SignedCookieJar::from_headers(headers, cookie_key(&state.config.secret_key_base))
}

fn redirect(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

/// The collection path of a simple type, as its routes and forms use it.
fn collection_path(kind: AccountableType) -> &'static str {
    match kind {
        AccountableType::Depository => "/depositories",
        AccountableType::CreditCard => "/credit_cards",
        AccountableType::Vehicle => "/vehicles",
        AccountableType::OtherAsset => "/other_assets",
        AccountableType::OtherLiability => "/other_liabilities",
        AccountableType::Property => "/properties",
        _ => "/accounts",
    }
}

/// The form page for a new account (`id` is `None`) or a stored one. A refused submit passes its
/// error and is answered with 422, as Sure's `accountable_resource` re-renders the form.
async fn render_form(
    state: &AppState,
    current: &CurrentUser,
    kind: AccountableType,
    id: Option<Uuid>,
    values: &FormValues,
    error: Option<Invalid>,
) -> Response {
    let text = error.as_ref().map(invalid_message);
    render_message(
        state,
        current,
        kind,
        id,
        values,
        text.as_deref().map(forms::FormMessage::Error),
    )
    .await
}

/// The form page with `message` above its fields. An error answers 422, a notice 200.
pub async fn render_message(
    state: &AppState,
    current: &CurrentUser,
    kind: AccountableType,
    id: Option<Uuid>,
    values: &FormValues,
    message: Option<forms::FormMessage<'_>>,
) -> Response {
    let base = collection_path(kind);
    let action = match id {
        Some(id) => format!("{base}/{id}"),
        None => base.to_string(),
    };
    let creating = id.is_none();
    let method = if creating { "post" } else { "patch" };
    let title_key = if creating {
        "accounts.form.new_title"
    } else {
        "accounts.form.edit_title"
    };
    let form = forms::account_form(kind, &action, method, values, message, creating);
    let body = match id {
        Some(id) if kind == AccountableType::Property => {
            forms::with_property_tabs(id, "overview", form)
        }
        _ => form,
    };
    let page = forms::form_page(state, current, kind, title_key, &action, body).await;
    let status = if matches!(message, Some(forms::FormMessage::Error(_))) {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    (status, HtmlResponse(page.0)).into_response()
}

pub async fn new_of(
    state: AppState,
    current: CurrentUser,
    kind: AccountableType,
    headers: HeaderMap,
    query: Fields,
) -> Result<Response, kernel::AppError> {
    // Sure's depository and credit card pages show the method selector on `step=method_select`;
    // the other simple types ignore the step.
    let method_select = query
        .iter()
        .any(|(key, value)| key == "step" && value == "method_select");
    if method_select
        && matches!(
            kind,
            AccountableType::Depository | AccountableType::CreditCard
        )
    {
        let response = index::method_selector(
            &state,
            &current,
            &format!("{}/new", collection_path(kind)),
            "/accounts/new",
            return_to::query_value(&query),
        )
        .await;
        return Ok(return_to::store(&state, &headers, &query, response));
    }
    let today = current.family.local_date(Utc::now());
    let values = FormValues {
        opening_balance_date: service::default_opening_date(today).to_string(),
        // Sure's Property defaults its area unit to square feet.
        area_unit: "sqft".to_string(),
        card: (kind == AccountableType::CreditCard).then(|| CardFormValues {
            day_count_convention: DAY_COUNT_BASES[0].0.to_string(),
            ..CardFormValues::default()
        }),
        return_to: return_to::query_value(&query)
            .unwrap_or_default()
            .to_string(),
        ..FormValues::default()
    };
    let response = render_form(&state, &current, kind, None, &values, None).await;
    Ok(return_to::store(&state, &headers, &query, response))
}

pub async fn create_of(
    state: AppState,
    current: CurrentUser,
    headers: HeaderMap,
    kind: AccountableType,
    fields: Fields,
) -> Result<Response, kernel::AppError> {
    create_with(state, current, headers, kind, fields, false).await
}

/// Creates the account. A draft (a property in its setup wizard) goes on to its balances step;
/// every other account goes to its page.
pub async fn create_with(
    state: AppState,
    current: CurrentUser,
    headers: HeaderMap,
    kind: AccountableType,
    fields: Fields,
    draft: bool,
) -> Result<Response, kernel::AppError> {
    let input = match new_account(&fields, current.family.currency.as_deref(), kind, draft) {
        Ok(input) => input,
        Err(error) => {
            let values = values_from(&fields);
            return Ok(render_form(&state, &current, kind, None, &values, Some(error)).await);
        }
    };
    let account_id =
        service::create_account(&state, current.user.id, &current.family, kind, input).await?;
    let notice = Flash::notice(forms::notice_message("accounts.create.success", kind));
    if draft {
        return Ok((
            flash::set(cookies(&headers, &state), &notice),
            redirect(&format!("/properties/{account_id}/balances")),
        )
            .into_response());
    }
    // Sure's create: the form's return_to, else the one the account form stored, else the account
    // page. The stored one is consumed, so a stale value cannot reach a later flow.
    let form_return_to = account_field(&fields, "return_to").and_then(return_to::safe);
    let jar = cookies(&headers, &state);
    let (jar, stored) = match form_return_to {
        Some(_) => (jar, None),
        None => return_to::take(jar),
    };
    let location = form_return_to
        .map(str::to_string)
        .or(stored)
        .unwrap_or_else(|| format!("/accounts/{account_id}"));
    Ok((flash::set(jar, &notice), redirect(&location)).into_response())
}

/// The stored values of account `id` as its edit form shows them, with the `return_to` of the
/// request. `None` when the family has no account of this kind with that id.
pub async fn stored_values(
    db: &kernel::db::Db,
    family_id: Uuid,
    kind: AccountableType,
    id: Uuid,
    query: &Fields,
) -> Result<Option<FormValues>, kernel::AppError> {
    let Some(edit) = accounts::find_edit_fields(db, family_id, id, kind.table()).await? else {
        return Ok(None);
    };
    let values = FormValues {
        name: edit.name,
        balance: edit.balance.to_string(),
        subtype: edit.subtype.unwrap_or_default(),
        institution_name: edit.institution_name.unwrap_or_default(),
        institution_domain: edit.institution_domain.unwrap_or_default(),
        notes: edit.notes.unwrap_or_default(),
        exclude_from_reports: edit.exclude_from_reports,
        year_built: edit.year_built.map(|y| y.to_string()).unwrap_or_default(),
        area_value: edit.area_value.map(|a| a.to_string()).unwrap_or_default(),
        // A property with no stored unit reads as Sure's default, square feet.
        area_unit: edit.area_unit.unwrap_or_else(|| "sqft".to_string()),
        make: edit.make.unwrap_or_default(),
        model: edit.model.unwrap_or_default(),
        year: edit.year.map(|y| y.to_string()).unwrap_or_default(),
        mileage_value: edit
            .mileage_value
            .map(|m| m.to_string())
            .unwrap_or_default(),
        mileage_unit: edit.mileage_unit.unwrap_or_else(|| "mi".to_string()),
        // The price field shows two decimals; the shown price keeps one, as Sure's form does.
        purchase_price: edit
            .purchase_price
            .map(|p| format!("{p:.2}"))
            .unwrap_or_default(),
        purchase_price_shown: edit
            .purchase_price
            .map(|p| format!("{p:.1}"))
            .unwrap_or_default(),
        purchase_date: edit
            .purchase_date
            .map(|d| d.to_string())
            .unwrap_or_default(),
        card: edit.card,
        return_to: return_to::query_value(query)
            .unwrap_or_default()
            .to_string(),
        ..FormValues::default()
    };
    Ok(Some(values))
}

pub async fn edit_of(
    state: AppState,
    current: CurrentUser,
    kind: AccountableType,
    id: Uuid,
    headers: HeaderMap,
    query: Fields,
) -> Result<Response, kernel::AppError> {
    let Some(values) = stored_values(&state.db, current.family.id, kind, id, &query).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let response = render_form(&state, &current, kind, Some(id), &values, None).await;
    Ok(return_to::store(&state, &headers, &query, response))
}

/// What a submitted update of an account did: saved, refused with the reason the form shows, or
/// found no account of the family.
pub enum Written {
    Saved,
    Refused(Invalid),
    NotFound,
}

/// Validates the submitted fields and writes them to account `id`, as Sure's `update` does.
pub async fn write_update(
    state: &AppState,
    current: &CurrentUser,
    kind: AccountableType,
    id: Uuid,
    fields: &Fields,
) -> Result<Written, kernel::AppError> {
    write_update_with(state, current, kind, id, fields, update::NoAccountableWrite).await
}

/// [`write_update`] with the accountable's own write inside the edit's transaction.
pub async fn write_update_with(
    state: &AppState,
    current: &CurrentUser,
    kind: AccountableType,
    id: Uuid,
    fields: &Fields,
    accountable: impl update::AccountableWrite,
) -> Result<Written, kernel::AppError> {
    // Sure's update assigns the balance only when it is present, so a blank one keeps the balance.
    let balance = account_field(fields, "balance")
        .filter(|b| decimal_input::is_present(b))
        .map(decimal_input::to_d);
    let name = match service::validate_name(account_field(fields, "name")) {
        Ok(name) => name,
        Err(error) => {
            return Ok(Written::Refused(error));
        }
    };
    let credit_card = if kind == AccountableType::CreditCard {
        let previous = accounts::stored_card(&state.db, current.family.id, id).await?;
        match credit_card_columns(fields, previous.as_ref()) {
            Ok(columns) => Some(columns),
            Err(message) => return Ok(Written::Refused(Invalid::StatementDay(message))),
        }
    } else {
        None
    };
    if non_blank(accountable_field(fields, "purchase_date"))
        .is_some_and(|date| chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d").is_err())
    {
        let message = service::purchase_date_message(&t("errors.messages.invalid"));
        return Ok(Written::Refused(Invalid::PurchaseDate(message)));
    }
    let edit = AccountEdit {
        name,
        balance,
        subtype: subtype(fields),
        notes: non_blank(account_field(fields, "notes")),
        keep_notes: account_field(fields, "notes").is_none(),
        institution_name: non_blank(account_field(fields, "institution_name")),
        institution_domain: non_blank(account_field(fields, "institution_domain")),
        exclude_from_reports: account_field(fields, "exclude_from_reports") == Some("1"),
        currency: non_blank(account_field(fields, "currency")).map(|c| c.to_ascii_uppercase()),
        property: (kind == AccountableType::Property).then(|| property_columns(fields)),
        vehicle: (kind == AccountableType::Vehicle).then(|| VehicleEdit {
            columns: vehicle_columns(fields),
            purchase: purchase_edit(fields),
        }),
        credit_card,
    };
    let today = current.family.local_date(Utc::now());
    match update::update_account_with(state, current.family.id, id, kind, today, edit, accountable)
        .await?
    {
        update::Outcome::Saved => Ok(Written::Saved),
        update::Outcome::NotFound => Ok(Written::NotFound),
        update::Outcome::PurchaseDate(message) => {
            Ok(Written::Refused(Invalid::PurchaseDate(message)))
        }
        update::Outcome::AccountableRefused(message) => {
            Ok(Written::Refused(Invalid::Accountable(message)))
        }
    }
}

pub async fn update_of(
    state: AppState,
    current: CurrentUser,
    headers: HeaderMap,
    kind: AccountableType,
    id: Uuid,
    fields: Fields,
) -> Result<Response, kernel::AppError> {
    match write_update(&state, &current, kind, id, &fields).await? {
        Written::NotFound => Ok(StatusCode::NOT_FOUND.into_response()),
        Written::Refused(error) => {
            let values = values_from(&fields);
            Ok(render_form(&state, &current, kind, Some(id), &values, Some(error)).await)
        }
        Written::Saved => {
            let notice = Flash::notice(forms::notice_message("accounts.update.success", kind));
            let jar = flash::set(cookies(&headers, &state), &notice);
            // Sure's `redirect_back_or_to`: the page the form was opened on, else the account page.
            let target =
                turbo::same_host_referer(&headers).unwrap_or_else(|| format!("/accounts/{id}"));
            if turbo::accepts_stream(&headers) {
                return Ok((jar, turbo::redirect_stream(&target)).into_response());
            }
            Ok((jar, redirect(&target)).into_response())
        }
    }
}

pub async fn new_depository(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    new_of(state, current, AccountableType::Depository, headers, query).await
}

pub async fn create_depository(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    create_of(state, current, headers, AccountableType::Depository, fields).await
}

pub async fn edit_depository(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    edit_of(
        state,
        current,
        AccountableType::Depository,
        id,
        headers,
        query,
    )
    .await
}

pub async fn update_depository(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    update_of(
        state,
        current,
        headers,
        AccountableType::Depository,
        id,
        fields,
    )
    .await
}

pub async fn new_credit_card(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    new_of(state, current, AccountableType::CreditCard, headers, query).await
}

pub async fn create_credit_card(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    create_of(state, current, headers, AccountableType::CreditCard, fields).await
}

pub async fn edit_credit_card(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    edit_of(
        state,
        current,
        AccountableType::CreditCard,
        id,
        headers,
        query,
    )
    .await
}

pub async fn update_credit_card(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    update_of(
        state,
        current,
        headers,
        AccountableType::CreditCard,
        id,
        fields,
    )
    .await
}

pub async fn new_vehicle(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    new_of(state, current, AccountableType::Vehicle, headers, query).await
}

pub async fn create_vehicle(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    create_of(state, current, headers, AccountableType::Vehicle, fields).await
}

pub async fn edit_vehicle(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    edit_of(state, current, AccountableType::Vehicle, id, headers, query).await
}

pub async fn update_vehicle(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    update_of(
        state,
        current,
        headers,
        AccountableType::Vehicle,
        id,
        fields,
    )
    .await
}

pub async fn new_other_asset(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    new_of(state, current, AccountableType::OtherAsset, headers, query).await
}

pub async fn create_other_asset(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    create_of(state, current, headers, AccountableType::OtherAsset, fields).await
}

pub async fn edit_other_asset(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    edit_of(
        state,
        current,
        AccountableType::OtherAsset,
        id,
        headers,
        query,
    )
    .await
}

pub async fn update_other_asset(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    update_of(
        state,
        current,
        headers,
        AccountableType::OtherAsset,
        id,
        fields,
    )
    .await
}

pub async fn new_other_liability(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    new_of(
        state,
        current,
        AccountableType::OtherLiability,
        headers,
        query,
    )
    .await
}

pub async fn create_other_liability(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    create_of(
        state,
        current,
        headers,
        AccountableType::OtherLiability,
        fields,
    )
    .await
}

pub async fn edit_other_liability(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    edit_of(
        state,
        current,
        AccountableType::OtherLiability,
        id,
        headers,
        query,
    )
    .await
}

pub async fn update_other_liability(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    update_of(
        state,
        current,
        headers,
        AccountableType::OtherLiability,
        id,
        fields,
    )
    .await
}

/// `PATCH /accounts/:id/toggle_exclude_from_reports`, then back to the account list.
pub async fn toggle_exclude_from_reports(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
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
) -> Result<Response, kernel::AppError> {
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
) -> Result<Response, kernel::AppError> {
    if accounts::find_for_family(&state.db, current.family.id, id)
        .await?
        .is_none()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    kernel::sync::request(&state.db, id, None).await?;
    Ok(redirect(&format!("/accounts/{id}")))
}

/// Redirects to `to`, carrying `flash` to the page it lands on when there is one.
pub(crate) fn redirect_with_flash(
    state: &AppState,
    headers: &HeaderMap,
    flash: Option<Flash>,
    to: &str,
) -> Response {
    match flash {
        Some(flash) => (flash::set(cookies(headers, state), &flash), redirect(to)).into_response(),
        None => redirect(to),
    }
}

/// Whether the family's account `id` may be the transaction default: a cash or credit card account
/// that is active and not linked to a provider, as Sure's `eligible_for_transaction_default?`.
/// `None` when the family has no such account.
async fn default_eligible(
    db: &kernel::db::Db,
    family_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<bool>> {
    let row: Option<(String, Option<String>, bool)> = sqlx::query_as(
        "SELECT a.accountable_type, a.status, \
            (a.plaid_account_id IS NOT NULL OR a.simplefin_account_id IS NOT NULL \
             OR EXISTS (SELECT 1 FROM account_providers p WHERE p.account_id = a.id)) \
           FROM accounts a WHERE a.family_id = $1 AND a.id = $2",
    )
    .bind(family_id)
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(kind, status, linked)| {
        matches!(kind.as_str(), "Depository" | "CreditCard")
            && status.as_deref() == Some("active")
            && !linked
    }))
}

/// `PATCH /accounts/:id/set_default`: makes a cash or credit card account the viewer's default for
/// transactions. Any other account is refused with an alert, as Sure's `set_default` does.
pub async fn set_default(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let Some(eligible) = default_eligible(&state.db, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let flash = if eligible {
        sqlx::query(
            "UPDATE users SET default_account_id = $2, updated_at = (now() AT TIME ZONE 'utc') \
              WHERE id = $1",
        )
        .bind(current.user.id)
        .bind(id)
        .execute(&state.db)
        .await?;
        None
    } else {
        Some(Flash::alert(t("accounts.set_default.depository_only")))
    };
    Ok(redirect_with_flash(&state, &headers, flash, "/accounts"))
}

/// `PATCH /accounts/:id/remove_default`: clears the viewer's default account, as Sure does.
pub async fn remove_default(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    if accounts::find_for_family(&state.db, current.family.id, id)
        .await?
        .is_none()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    sqlx::query(
        "UPDATE users SET default_account_id = NULL, updated_at = (now() AT TIME ZONE 'utc') \
          WHERE id = $1",
    )
    .bind(current.user.id)
    .execute(&state.db)
    .await?;
    Ok(redirect_with_flash(&state, &headers, None, "/accounts"))
}

/// `POST /accounts/sync_all`: requests a sync for every account of the family, then back to the
/// list.
pub async fn sync_all(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM accounts WHERE family_id = $1")
        .bind(current.family.id)
        .fetch_all(&state.db)
        .await?;
    for id in ids {
        kernel::sync::request(&state.db, id, None).await?;
    }
    let notice = Flash::notice(t("accounts.sync_all.syncing"));
    Ok(redirect_with_flash(
        &state,
        &headers,
        Some(notice),
        "/accounts",
    ))
}

/// `snake_case` group key to its Rails class name, as `credit_card` to `CreditCard`.
pub(crate) fn camel_case(snake: &str) -> String {
    snake
        .split('_')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        })
        .collect()
}

/// `PATCH /accounts/reorder`: stores the drag-and-drop order of one account group for the viewer,
/// as Sure's `reorder` does. Only the family's accounts of that group are kept, up to 500.
pub async fn reorder(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let group = field(&fields, "group").unwrap_or_default().to_string();
    let Some(kind) = AccountableType::parse(&camel_case(&group)) else {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response());
    };
    let requested: Vec<Uuid> = fields
        .iter()
        .filter(|(key, _)| key == "account_ids[]" || key == "account_ids")
        .filter_map(|(_, value)| value.parse().ok())
        .take(500)
        .collect();
    let owned: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM accounts WHERE family_id = $1 AND accountable_type = $2 AND id = ANY($3)",
    )
    .bind(current.family.id)
    .bind(kind.as_str())
    .bind(&requested)
    .fetch_all(&state.db)
    .await?;
    let ordered: Vec<String> = requested
        .iter()
        .filter(|id| owned.contains(id))
        .map(Uuid::to_string)
        .collect();

    User::with_locked_preferences(&state.db, current.user.id, move |prefs| {
        let mut order = prefs
            .get("manual_account_order")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        order.insert(group, Value::from(ordered));
        prefs.insert("manual_account_order".to_string(), Value::Object(order));
    })
    .await?;
    Ok(StatusCode::OK.into_response())
}
