//! Properties (Sure's `properties_controller`): the property form reuses the simple types' handlers,
//! with the property's own columns. The balances screen writes a balance as a current-balance
//! anchor, and the address is the property's row in `addresses`.

use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use chrono::Utc;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::db::Db;
use kernel::models::AccountableType;
use rust_decimal::Decimal;
use ui::i18n::t;
use uuid::Uuid;

use crate::accounts;
use crate::forms::{self, AddressValues};
use crate::handlers::{self, Fields, cookies};
use crate::update::{self, AccountEdit};

const KIND: AccountableType = AccountableType::Property;

/// `account[<name>]` from the submitted fields, the last one sent.
fn account_value<'a>(fields: &'a Fields, name: &str) -> Option<&'a str> {
    let key = format!("account[{name}]");
    fields
        .iter()
        .rev()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.as_str())
}

/// `address[<name>]` from the submitted fields, trimmed; blank reads as empty.
fn address_value(fields: &Fields, name: &str) -> String {
    let key = format!("address[{name}]");
    fields
        .iter()
        .rev()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.trim().to_string())
        .unwrap_or_default()
}

fn redirect(id: Uuid) -> Response {
    (
        StatusCode::FOUND,
        [(header::LOCATION, format!("/accounts/{id}"))],
    )
        .into_response()
}

/// The accountable id of the account `id`, which is the `properties` row and the address owner.
async fn accountable_id(db: &Db, id: Uuid) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
}

pub async fn new_property(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Response, kernel::AppError> {
    handlers::new_of(state, current, KIND).await
}

pub async fn create_property(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    handlers::create_of(state, current, headers, KIND, fields).await
}

pub async fn edit_property(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    handlers::edit_of(state, current, KIND, id).await
}

pub async fn update_property(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    handlers::update_of(state, current, headers, KIND, id, fields).await
}

/// `GET /properties/:id/balances`: the balance screen, with the stored balance.
pub async fn balances(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let Some(edit) =
        accounts::find_edit_fields(&state.db, current.family.id, id, KIND.table()).await?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let path = format!("/properties/{id}/balances");
    let form = forms::balances_form(&path, &edit.balance.to_string(), None);
    let body = forms::with_property_tabs(id, "value", form);
    let page = forms::form_page(
        &state,
        &current,
        KIND,
        "accounts.form.balances_title",
        &path,
        body,
    )
    .await;
    Ok(HtmlResponse(page.0).into_response())
}

/// `PATCH /properties/:id/balances`: writes the balance as a current-balance anchor, when it
/// changed, and returns to the account page.
pub async fn update_balances(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let Some(edit) =
        accounts::find_edit_fields(&state.db, current.family.id, id, KIND.table()).await?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let path = format!("/properties/{id}/balances");
    let submitted = account_value(&fields, "balance").unwrap_or_default();
    let Ok(balance) = submitted.trim().parse::<Decimal>() else {
        let message = t("accounts.form.errors.balance_missing");
        let form = forms::balances_form(&path, submitted, Some(message.as_str()));
        let body = forms::with_property_tabs(id, "value", form);
        let page = forms::form_page(
            &state,
            &current,
            KIND,
            "accounts.form.balances_title",
            &path,
            body,
        )
        .await;
        return Ok((StatusCode::UNPROCESSABLE_ENTITY, HtmlResponse(page.0)).into_response());
    };
    let edit_values = AccountEdit {
        name: edit.name,
        balance: Some(balance),
        subtype: edit.subtype,
        notes: edit.notes,
        institution_name: edit.institution_name,
        institution_domain: edit.institution_domain,
        exclude_from_reports: edit.exclude_from_reports,
        property: None,
        vehicle: None,
        credit_card: None,
    };
    let today = current.family.local_date(Utc::now());
    match update::update_account(&state, current.family.id, id, KIND, today, edit_values).await? {
        update::Outcome::Saved => {}
        update::Outcome::NotFound => return Ok(StatusCode::NOT_FOUND.into_response()),
        update::Outcome::PurchaseDate(_) => {
            return Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response());
        }
    }
    let notice = Flash::notice(forms::type_message("accounts.update.success", KIND));
    Ok((flash::set(cookies(&headers, &state), &notice), redirect(id)).into_response())
}

/// `GET /properties/:id/address`: the address screen, with the stored address.
pub async fn address(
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
    let owner = accountable_id(&state.db, id).await?;
    let values = match owner {
        Some(owner) => find_address(&state.db, owner).await?,
        None => AddressValues::default(),
    };
    let path = format!("/properties/{id}/address");
    let form = forms::address_form(&path, &values);
    let body = forms::with_property_tabs(id, "address", form);
    let page = forms::form_page(
        &state,
        &current,
        KIND,
        "accounts.form.address_title",
        &path,
        body,
    )
    .await;
    Ok(HtmlResponse(page.0).into_response())
}

/// `PATCH /properties/:id/address`: stores the address for the property, then returns to it.
pub async fn update_address(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    if accounts::find_for_family(&state.db, current.family.id, id)
        .await?
        .is_none()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let Some(owner) = accountable_id(&state.db, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let values = AddressValues {
        line1: address_value(&fields, "line1"),
        line2: address_value(&fields, "line2"),
        locality: address_value(&fields, "locality"),
        region: address_value(&fields, "region"),
        country: address_value(&fields, "country"),
        postal_code: address_value(&fields, "postal_code"),
        county: address_value(&fields, "county"),
    };
    save_address(&state.db, owner, &values).await?;
    let notice = Flash::notice(forms::type_message("accounts.update.success", KIND));
    Ok((flash::set(cookies(&headers, &state), &notice), redirect(id)).into_response())
}

/// The property's address, or the empty address when it has none yet.
async fn find_address(db: &Db, owner: Uuid) -> sqlx::Result<AddressValues> {
    type Row = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let row: Option<Row> = sqlx::query_as(
        "SELECT line1, line2, locality, region, country, postal_code, county FROM addresses \
          WHERE addressable_type = 'Property' AND addressable_id = $1 LIMIT 1",
    )
    .bind(owner)
    .fetch_optional(db)
    .await?;
    Ok(row
        .map(
            |(line1, line2, locality, region, country, postal_code, county)| AddressValues {
                line1: line1.unwrap_or_default(),
                line2: line2.unwrap_or_default(),
                locality: locality.unwrap_or_default(),
                region: region.unwrap_or_default(),
                country: country.unwrap_or_default(),
                postal_code: postal_code.unwrap_or_default(),
                county: county.unwrap_or_default(),
            },
        )
        .unwrap_or_default())
}

/// Updates the property's address row, or inserts it the first time.
async fn save_address(db: &Db, owner: Uuid, values: &AddressValues) -> sqlx::Result<()> {
    let now = Utc::now().naive_utc();
    let parts = [
        &values.line1,
        &values.line2,
        &values.locality,
        &values.region,
        &values.country,
        &values.postal_code,
        &values.county,
    ]
    .map(|value| (!value.is_empty()).then_some(value.as_str()));
    let updated = sqlx::query(
        "UPDATE addresses SET line1 = $2, line2 = $3, locality = $4, region = $5, country = $6, \
             postal_code = $7, county = $8, updated_at = $9 \
          WHERE addressable_type = 'Property' AND addressable_id = $1",
    )
    .bind(owner)
    .bind(parts[0])
    .bind(parts[1])
    .bind(parts[2])
    .bind(parts[3])
    .bind(parts[4])
    .bind(parts[5])
    .bind(parts[6])
    .bind(now)
    .execute(db)
    .await?;
    if updated.rows_affected() == 0 {
        sqlx::query(
            "INSERT INTO addresses (id, addressable_id, addressable_type, line1, line2, locality, \
                 region, country, postal_code, county, created_at, updated_at) \
             VALUES ($1, $2, 'Property', $3, $4, $5, $6, $7, $8, $9, $10, $10)",
        )
        .bind(Uuid::new_v4())
        .bind(owner)
        .bind(parts[0])
        .bind(parts[1])
        .bind(parts[2])
        .bind(parts[3])
        .bind(parts[4])
        .bind(parts[5])
        .bind(parts[6])
        .bind(now)
        .execute(db)
        .await?;
    }
    Ok(())
}
