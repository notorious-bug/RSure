//! Properties (Sure's `properties_controller`): the property form reuses the simple types' handlers,
//! with the property's own columns. A new property is a draft until its setup wizard's address
//! step activates it. A draft's value step writes its purchase price as the opening anchor, on the
//! purchase date. An active property's balances screen writes its market value, and its address
//! is the property's row in `addresses`.

use anyhow::Context;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use chrono::{NaiveDate, Utc};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::db::Db;
use kernel::hooks::{EntryChange, EntryChanged};
use kernel::models::AccountableType;
use kernel::money::Currency;
use kernel::sync;
use rust_decimal::Decimal;
use ui::i18n::t;
use uuid::Uuid;

use crate::accounts::{self, AccountDetail};
use crate::balances::{self, Account as BalanceAccount};
use crate::decimal_input;
use crate::forms::{self, AddressValues, BalanceValues};
use crate::handlers::{self, Fields, cookies};
use crate::return_to;
use crate::service;
use crate::turbo;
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

/// The accountable id of the account `id`, which is the `properties` row and the address owner.
async fn accountable_id(db: &Db, id: Uuid) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
}

/// The property `id` of the family, with its status; `None` for any other account.
async fn find_property(db: &Db, family_id: Uuid, id: Uuid) -> sqlx::Result<Option<AccountDetail>> {
    Ok(accounts::find_for_family(db, family_id, id)
        .await?
        .filter(|account| account.accountable_type == KIND.as_str()))
}

pub async fn new_property(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    handlers::new_of(state, current, KIND, headers, query).await
}

/// `POST /properties`: creates a draft, which goes on to the balances step.
pub async fn create_property(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    handlers::create_with(state, current, headers, KIND, fields, true).await
}

pub async fn edit_property(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    handlers::edit_of(state, current, KIND, id, headers, query).await
}

/// `PATCH /properties/:id`. An active property answers with its overview form and the notice; a
/// draft goes on to its balances step. A refused update answers with Sure's message and a 422.
pub async fn update_property(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let Some(account) = find_property(&state.db, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    match handlers::write_update(&state, &current, KIND, id, &fields).await? {
        handlers::Written::NotFound => Ok(StatusCode::NOT_FOUND.into_response()),
        handlers::Written::Refused(_) => {
            let values = handlers::values_from(&fields);
            let message = forms::FormMessage::Error("Unable to update property details.");
            Ok(
                handlers::render_message(&state, &current, KIND, Some(id), &values, Some(message))
                    .await,
            )
        }
        handlers::Written::Saved if account.status == "draft" => {
            Ok(redirect_to(&format!("/properties/{id}/balances")))
        }
        handlers::Written::Saved => {
            let Some(values) =
                handlers::stored_values(&state.db, current.family.id, KIND, id, &Fields::new())
                    .await?
            else {
                return Ok(StatusCode::NOT_FOUND.into_response());
            };
            let message = forms::FormMessage::Notice("Property details updated successfully.");
            Ok(
                handlers::render_message(&state, &current, KIND, Some(id), &values, Some(message))
                    .await,
            )
        }
    }
}

/// `GET /properties/:id/balances`: the value step of a draft (its purchase price and date), or
/// the market value of an active property.
pub async fn balances(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    let Some(account) = find_property(&state.db, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let today = current.family.local_date(Utc::now());
    let draft = account.status == "draft";
    let values = if draft {
        let (price, purchase_date) = saved_purchase(&state.db, &account, today).await?;
        BalanceValues {
            balance: format!("{price:.2}"),
            currency: account.currency.clone(),
            purchase_date: purchase_date.to_string(),
        }
    } else {
        BalanceValues {
            balance: account.balance.to_string(),
            currency: account.currency.clone(),
            purchase_date: String::new(),
        }
    };
    let response = balances_page(&state, &current, id, draft, &values, None, StatusCode::OK).await;
    Ok(return_to::store(&state, &headers, &query, response))
}

/// The purchase price saved on a draft (its opening anchor's amount, or the draft's balance before
/// any was saved) and the purchase date the value step shows.
async fn saved_purchase(
    db: &Db,
    account: &AccountDetail,
    today: NaiveDate,
) -> anyhow::Result<(Decimal, NaiveDate)> {
    let mut conn = db.acquire().await?;
    let anchor = balances::opening_anchor(&mut conn, account.id).await?;
    let price = anchor
        .as_ref()
        .map_or(account.balance, |anchor| anchor.amount);
    let date = balances::purchase_default_date(&mut conn, account.id, today).await?;
    Ok((price, date))
}

/// The balances screen, with `values` and an optional error.
async fn balances_page(
    state: &AppState,
    current: &CurrentUser,
    id: Uuid,
    draft: bool,
    values: &BalanceValues,
    message: Option<forms::FormMessage<'_>>,
    status: StatusCode,
) -> Response {
    let path = format!("/properties/{id}/balances");
    let form = forms::balances_form(&path, draft, values, message);
    let body = forms::with_property_tabs(id, "value", form);
    let page = forms::form_page(
        state,
        current,
        KIND,
        "accounts.form.balances_title",
        &path,
        body,
    )
    .await;
    (status, HtmlResponse(page.0)).into_response()
}

/// The balances screen again after a rejected submission, with its error and a 422.
async fn rejected(
    state: &AppState,
    current: &CurrentUser,
    id: Uuid,
    draft: bool,
    values: BalanceValues,
    message: String,
) -> Response {
    balances_page(
        state,
        current,
        id,
        draft,
        &values,
        Some(forms::FormMessage::Error(&message)),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await
}

/// What the balance field shows after a rejected submission: what was typed, or the saved price
/// when the field was left blank.
fn shown_balance(submitted: &str, saved: Decimal) -> String {
    match submitted.parse::<Decimal>() {
        Ok(balance) => format!("{balance:.2}"),
        Err(_) if submitted.is_empty() => format!("{saved:.2}"),
        Err(_) => submitted.to_string(),
    }
}

/// `PATCH /properties/:id/balances`. A draft's value step checks the currency, then the purchase
/// date, then the price, and writes the purchase price as the opening anchor on the purchase date
/// (moving the one it has, if any). An active property's balance becomes a current-balance
/// anchor, when it changed, and the page returns to the account.
pub async fn update_balances(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let Some(account) = find_property(&state.db, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let Some(edit) =
        accounts::find_edit_fields(&state.db, current.family.id, id, KIND.table()).await?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let today = current.family.local_date(Utc::now());
    let draft = account.status == "draft";
    let submitted_balance = account_value(&fields, "balance")
        .unwrap_or_default()
        .trim()
        .to_string();
    let submitted_currency = account_value(&fields, "currency")
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    // Kept as sent: a date with stray characters is invalid, not trimmed into a valid one.
    let submitted_date = account_value(&fields, "purchase_date")
        .unwrap_or_default()
        .to_string();
    let date_blank = submitted_date.trim().is_empty();
    let currency_known =
        submitted_currency.is_empty() || Currency::find(&submitted_currency).is_some();
    let (saved, default_date) = if draft {
        saved_purchase(&state.db, &account, today).await?
    } else {
        (account.balance, today)
    };

    // The values after a rejected submission: what was typed, except a currency the list lacks.
    let shown = || BalanceValues {
        balance: shown_balance(&submitted_balance, saved),
        currency: if currency_known && !submitted_currency.is_empty() {
            submitted_currency.clone()
        } else {
            account.currency.clone()
        },
        purchase_date: if date_blank {
            default_date.to_string()
        } else {
            submitted_date.clone()
        },
    };

    if !currency_known {
        let message = t("properties.update_balances.invalid_currency");
        return Ok(rejected(&state, &current, id, draft, shown(), message).await);
    }
    let purchase_date = if draft {
        let date = if date_blank {
            Some(default_date)
        } else {
            NaiveDate::parse_from_str(&submitted_date, "%Y-%m-%d")
                .ok()
                .filter(|date| balances::purchase_date_in_range(*date, today))
        };
        match date {
            Some(date) => Some(date),
            None => {
                let message = t("properties.update_balances.invalid_purchase_date");
                return Ok(rejected(&state, &current, id, draft, shown(), message).await);
            }
        }
    } else {
        None
    };
    // Sure reads the price with String#to_d, so a blank or non-numeric price is 0 and is saved.
    let balance = decimal_input::to_d(&submitted_balance);
    let currency = (!submitted_currency.is_empty()).then(|| submitted_currency.clone());

    let Some(purchase_date) = purchase_date else {
        return update_market_value(&state, &current, id, edit, (currency, balance)).await;
    };
    let now = Utc::now().naive_utc();
    let mut tx = state.db.begin().await?;
    if let Some(code) = &currency {
        sqlx::query("UPDATE accounts SET currency = $2, updated_at = $3 WHERE id = $1")
            .bind(id)
            .bind(code)
            .bind(now)
            .execute(&mut *tx)
            .await?;
    }
    let currency_now = currency.unwrap_or_else(|| account.currency.clone());
    let balance_account = BalanceAccount {
        id,
        currency: currency_now,
        kind: KIND,
    };
    if let Some(message) = balances::opening_date_error(&mut tx, id, Some(purchase_date)).await? {
        return Ok(rejected(&state, &current, id, draft, shown(), message.to_string()).await);
    }
    let outcome = balances::set_opening_balance(
        &mut tx,
        &balance_account,
        balance,
        Some(purchase_date),
        today,
        now,
    )
    .await?;
    if let Some(error) = outcome.error {
        return Ok(rejected(&state, &current, id, draft, shown(), error).await);
    }
    if let Some(written) = &outcome.written {
        // The amount was typed in the account's current currency, which a resubmitted step may
        // have changed, so the purchase valuation takes it too.
        sqlx::query("UPDATE entries SET currency = $2 WHERE id = $1")
            .bind(written.entry_id)
            .bind(&balance_account.currency)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE accounts SET balance = $2, updated_at = $3 WHERE id = $1")
        .bind(id)
        .bind(balance)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    sync::request_in(&mut tx, id, None, now).await?;
    tx.commit().await?;

    if let Some(written) = outcome.written {
        service::fire_entry_changed(
            &state,
            EntryChanged {
                family_id: current.family.id,
                account_id: id,
                entry_id: written.entry_id,
                change: if written.created {
                    EntryChange::Created
                } else {
                    EntryChange::Updated
                },
                date: written.date,
            },
        )
        .await;
    }
    Ok(redirect_to(&format!("/properties/{id}/address")))
}

/// The balance write of an active property: its currency, then its market value.
async fn update_market_value(
    state: &AppState,
    current: &CurrentUser,
    id: Uuid,
    edit: accounts::EditFields,
    (currency, balance): (Option<String>, Decimal),
) -> Result<Response, kernel::AppError> {
    let today = current.family.local_date(Utc::now());
    if let Some(code) = &currency {
        sqlx::query("UPDATE accounts SET currency = $2, updated_at = $3 WHERE id = $1")
            .bind(id)
            .bind(code)
            .bind(Utc::now().naive_utc())
            .execute(&state.db)
            .await?;
    }
    let edit_values = AccountEdit {
        name: edit.name,
        balance: Some(balance),
        subtype: edit.subtype,
        notes: edit.notes,
        keep_notes: false,
        institution_name: edit.institution_name,
        institution_domain: edit.institution_domain,
        exclude_from_reports: edit.exclude_from_reports,
        // The value step writes its currency before the market value.
        currency: None,
        property: None,
        vehicle: None,
        credit_card: None,
    };
    match update::update_account(state, current.family.id, id, KIND, today, edit_values).await? {
        update::Outcome::Saved => {}
        update::Outcome::NotFound => return Ok(StatusCode::NOT_FOUND.into_response()),
        update::Outcome::PurchaseDate(_) | update::Outcome::AccountableRefused(_) => {
            return Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response());
        }
    }
    let Some(account) = find_property(&state.db, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let values = BalanceValues {
        balance: account.balance.to_string(),
        currency: account.currency.clone(),
        purchase_date: String::new(),
    };
    let message = forms::FormMessage::Notice("Balance updated successfully.");
    Ok(balances_page(
        state,
        current,
        id,
        false,
        &values,
        Some(message),
        StatusCode::OK,
    )
    .await)
}

fn redirect_to(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

/// `GET /properties/:id/address`: the address screen, with the stored address.
pub async fn address(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<Fields>,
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
    let response = address_page(&state, &current, id, &values, None).await;
    Ok(return_to::store(&state, &headers, &query, response))
}

/// The address screen of property `id` with `values`, and `message` above its fields.
async fn address_page(
    state: &AppState,
    current: &CurrentUser,
    id: Uuid,
    values: &AddressValues,
    message: Option<forms::FormMessage<'_>>,
) -> Response {
    let path = format!("/properties/{id}/address");
    let form = forms::address_form(&path, values, message);
    let body = forms::with_property_tabs(id, "address", form);
    let page = forms::form_page(
        state,
        current,
        KIND,
        "accounts.form.address_title",
        &path,
        body,
    )
    .await;
    HtmlResponse(page.0).into_response()
}

/// `PATCH /properties/:id/address`. A draft's address step activates it and goes back to the
/// return_to the wizard was opened with, which the session kept; it is consumed here, so it cannot
/// reach a later flow. An active property's address screen answers with its notice.
pub async fn update_address(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let Some(account) = find_property(&state.db, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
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
    if account.status != "draft" {
        let message = forms::FormMessage::Notice("Address updated successfully.");
        return Ok(address_page(&state, &current, id, &values, Some(message)).await);
    }
    activate(&state.db, id).await?;
    let (jar, stored) = return_to::take(cookies(&headers, &state));
    let target = stored.unwrap_or_else(|| format!("/accounts/{id}"));
    if turbo::accepts_stream(&headers) {
        return Ok((jar, turbo::redirect_stream(&target)).into_response());
    }
    Ok((jar, redirect_to(&target)).into_response())
}

/// Makes a draft active, and syncs it, in one transaction.
async fn activate(db: &Db, id: Uuid) -> anyhow::Result<()> {
    let now = Utc::now().naive_utc();
    let mut tx = db.begin().await.context("begin the activation")?;
    sqlx::query(
        "UPDATE accounts SET status = 'active', updated_at = $2 WHERE id = $1 AND status = 'draft'",
    )
    .bind(id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sync::request_in(&mut tx, id, None, now).await?;
    tx.commit().await?;
    Ok(())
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
