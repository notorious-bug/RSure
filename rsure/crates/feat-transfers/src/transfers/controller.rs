//! `TransfersController`: the new, create, show, update, destroy and update_tags actions. Each
//! action answers HTML, or a Turbo Stream when the form submitted from Turbo asks for one, as Sure's
//! `respond_to` blocks do.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::NaiveDate;
use kernel::AppError;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::models::{Account, Category, Tag};
use kernel::period::today_in;
use uuid::Uuid;

use super::http::{
    Fields, accepts_turbo_stream, back_or, field, page, present, redirect_back_or_to,
    stream_redirect_back_or_to, stream_redirect_to, uuid_of, values,
};
use super::service::{self, Edit, EditError};
use super::views::{NewForm, Show, new_dialog, show_drawer};
use crate::creator::{Creator, CreatorError};
use crate::model::{self, TransferError, TransferView};
use ui::html::Html;
use ui::i18n::{t, t_with};

const TRANSACTIONS_PATH: &str = "/transactions";
const NEW_PATH: &str = "/transfers/new";

/// A failure the handler cannot answer with a page: a database or internal error.
fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> AppError {
    AppError(anyhow::Error::new(error))
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

/// The transfer of the request, when its legs belong to the current family. Sure's
/// `set_transfer` looks it up among `Current.family.transactions`.
async fn owned_transfer(
    state: &AppState,
    family_id: Uuid,
    transfer_id: Uuid,
) -> Result<Option<TransferView>, AppError> {
    let mut conn = state.db.acquire().await.map_err(internal)?;
    let Some(view) = model::load_view(&mut conn, transfer_id)
        .await
        .map_err(internal)?
    else {
        return Ok(None);
    };
    let belongs = [view.inflow.as_ref(), view.outflow.as_ref()]
        .into_iter()
        .flatten()
        .any(|leg| leg.account.family_id == family_id);
    Ok(belongs.then_some(view))
}

/// The family's active accounts, alphabetically (`accessible_accounts.active.alphabetically`).
async fn active_accounts(state: &AppState, family_id: Uuid) -> Result<Vec<Account>, AppError> {
    sqlx::query_as(
        "SELECT * FROM accounts WHERE family_id = $1 AND status = 'active' ORDER BY name",
    )
    .bind(family_id)
    .fetch_all(&state.db)
    .await
    .map_err(internal)
}

/// Every account of the family, as the form's currency map.
async fn account_currencies(
    state: &AppState,
    family_id: Uuid,
) -> Result<Vec<(Uuid, String)>, AppError> {
    let rows: Vec<(Uuid, Option<String>)> =
        sqlx::query_as("SELECT id, currency FROM accounts WHERE family_id = $1")
            .bind(family_id)
            .fetch_all(&state.db)
            .await
            .map_err(internal)?;
    Ok(rows
        .into_iter()
        .map(|(id, currency)| (id, currency.unwrap_or_else(|| "USD".to_string())))
        .collect())
}

/// The family's tags, alphabetically (`Current.family.tags.alphabetically`).
async fn family_tags(state: &AppState, family_id: Uuid) -> Result<Vec<Tag>, AppError> {
    sqlx::query_as("SELECT * FROM tags WHERE family_id = $1 ORDER BY LOWER(name)")
        .bind(family_id)
        .fetch_all(&state.db)
        .await
        .map_err(internal)
}

/// What the new-transfer form holds: the submitted values, or the blank form's defaults.
struct Draft {
    from_account_id: Option<Uuid>,
    to_account_id: Option<Uuid>,
    date: String,
    amount: String,
    exchange_rate: String,
    source_fee: String,
    destination_fee: String,
    tag_ids: Vec<Uuid>,
    idempotency_key: String,
}

/// Renders the new-transfer dialog with `draft`, showing `errors`.
async fn render_new(
    state: &AppState,
    current: &CurrentUser,
    jar: SignedCookieJar,
    draft: Draft,
    errors: Vec<String>,
    status: StatusCode,
) -> Result<Response, AppError> {
    let family_id = current.family.id;
    let form = NewForm {
        accounts: active_accounts(state, family_id).await?,
        account_currencies: account_currencies(state, family_id).await?,
        from_account_id: draft.from_account_id,
        to_account_id: draft.to_account_id,
        date: draft.date,
        amount: draft.amount,
        exchange_rate: draft.exchange_rate,
        source_fee: draft.source_fee,
        destination_fee: draft.destination_fee,
        tags: family_tags(state, family_id).await?,
        tag_ids: draft.tag_ids,
        idempotency_key: draft.idempotency_key,
        errors,
    };
    let body: Html = new_dialog(&form);
    Ok(page(
        state,
        current,
        jar,
        NEW_PATH,
        &t("transfers.new.title"),
        body,
        status,
    )
    .await)
}

/// `GET /transfers/new`.
pub async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,

    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let today = today_in(current.family.timezone.as_deref().unwrap_or(""));
    let draft = Draft {
        from_account_id: uuid_of(params.get("from_account_id").map(String::as_str)),
        to_account_id: None,
        date: today.to_string(),
        amount: String::new(),
        exchange_rate: String::new(),
        source_fee: String::new(),
        destination_fee: String::new(),
        tag_ids: Vec::new(),
        idempotency_key: Uuid::new_v4().to_string(),
    };
    render_new(&state, &current, jar, draft, Vec::new(), StatusCode::OK).await
}

/// A number the form submitted, as Ruby's `to_d` reads it: blank or unreadable is zero.
fn decimal_or_zero(text: &str) -> rust_decimal::Decimal {
    rust_decimal::Decimal::from_str_exact(text.trim()).unwrap_or(rust_decimal::Decimal::ZERO)
}

/// A boolean the form submitted, as Rails casts it: blank, `0`, `f`, `false` and `off` are false.
fn boolean(text: &str) -> bool {
    !matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "" | "0" | "f" | "false" | "off"
    )
}

/// Whether the form sent `name` at all, blank or not.
fn sent(fields: &Fields, name: &str) -> bool {
    fields.iter().any(|(key, _)| key == name)
}

/// Sure's `Money` in the error the create form shows for a rate that cannot convert.
fn exchange_rate_unavailable() -> String {
    t("transfers.create.exchange_rate_unavailable")
}

/// `POST /transfers`: the transfer and its legs, or the form again with what went wrong.
pub async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, AppError> {
    let family_id = current.family.id;
    let (Some(from), Some(to)) = (
        uuid_of(field(&fields, "transfer[from_account_id]")),
        uuid_of(field(&fields, "transfer[to_account_id]")),
    ) else {
        return Ok(not_found());
    };
    let idempotency_key = present(field(&fields, "transfer[idempotency_key]"))
        .filter(|key| kernel::uuid_format::valid(key))
        .map(str::to_string);
    let tag_ids: Vec<Uuid> = values(&fields, "transfer[tag_ids][]")
        .into_iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let submitted = Draft {
        from_account_id: Some(from),
        to_account_id: Some(to),
        date: field(&fields, "transfer[date]")
            .unwrap_or_default()
            .to_string(),
        amount: field(&fields, "transfer[amount]")
            .unwrap_or_default()
            .to_string(),
        exchange_rate: field(&fields, "transfer[exchange_rate]")
            .unwrap_or_default()
            .to_string(),
        source_fee: field(&fields, "transfer[source_fee_amount]")
            .unwrap_or_default()
            .to_string(),
        destination_fee: field(&fields, "transfer[destination_fee_amount]")
            .unwrap_or_default()
            .to_string(),
        tag_ids: tag_ids.clone(),
        idempotency_key: idempotency_key
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
    };

    let date = match present(field(&fields, "transfer[date]")) {
        Some(text) => match NaiveDate::parse_from_str(text, "%Y-%m-%d") {
            Ok(date) => date,
            Err(_) => {
                return render_new(
                    &state,
                    &current,
                    jar,
                    submitted,
                    vec![date_invalid()],
                    StatusCode::UNPROCESSABLE_ENTITY,
                )
                .await;
            }
        },
        None => today_in(current.family.timezone.as_deref().unwrap_or("")),
    };

    let creator = Creator {
        family_id,
        source_account_id: from,
        destination_account_id: to,
        date,
        amount: decimal_or_zero(field(&fields, "transfer[amount]").unwrap_or_default()),
        exchange_rate: present(field(&fields, "transfer[exchange_rate]")).map(decimal_or_zero),
        source_fee_amount: decimal_or_zero(
            field(&fields, "transfer[source_fee_amount]").unwrap_or_default(),
        ),
        destination_fee_amount: decimal_or_zero(
            field(&fields, "transfer[destination_fee_amount]").unwrap_or_default(),
        ),
        tag_ids,
        idempotency_key,
    };

    let errors = match creator.create(&state.db).await {
        Ok(created) => {
            crate::announce::entries_changed(
                &state,
                current.family.id,
                created.transfer.id,
                kernel::hooks::EntryChange::Created,
            )
            .await;
            let flash = Flash::notice(t("transfers.create.success"));
            return Ok(if accepts_turbo_stream(&headers) {
                stream_redirect_back_or_to(jar, &headers, TRANSACTIONS_PATH, &flash)
            } else {
                redirect_back_or_to(jar, &headers, TRANSACTIONS_PATH, &flash)
            });
        }
        Err(CreatorError::AccountNotFound) => return Ok(not_found()),
        Err(CreatorError::ExchangeRateUnavailable(_)) => vec![exchange_rate_unavailable()],
        Err(CreatorError::InvalidArgument(_)) => vec![date_invalid()],
        Err(CreatorError::StaleIdempotencyKey) => vec![t("transfers.create.stale_form")],
        Err(CreatorError::Transfer(TransferError::Invalid(errors))) => errors
            .iter()
            .map(|(key, count)| validation_message(key, *count))
            .collect(),
        Err(CreatorError::Transfer(TransferError::Taken)) => vec![t(
            "activerecord.errors.models.transfer.attributes.base.inflow_cannot_be_in_multiple_transfers",
        )],
        Err(CreatorError::UnknownCurrency(_)) => {
            return Err(internal(TransferError::NotFound));
        }
        Err(error) => return Err(internal(error)),
    };
    render_new(
        &state,
        &current,
        jar,
        submitted,
        errors,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await
}

/// `Date is invalid`, the message Sure's `errors.add(:date, t(".date_invalid"))` gives.
fn date_invalid() -> String {
    format!(
        "{} {}",
        t("transfers.form.date"),
        t("transfers.create.date_invalid")
    )
}

/// A transfer validation's message (`activerecord.errors.models.transfer.<key>`).
fn validation_message(key: &str, count: Option<i64>) -> String {
    let full = format!("activerecord.errors.models.transfer.{key}");
    match count {
        Some(count) => t_with(&full, &[("count", &count)]),
        None => t(&full),
    }
}

/// `GET /transfers/:id`: the drawer.
pub async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,

    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let family_id = current.family.id;
    let Some(view) = owned_transfer(&state, family_id, id).await? else {
        return Ok(not_found());
    };
    let categories: Vec<Category> =
        sqlx::query_as("SELECT * FROM categories WHERE family_id = $1 ORDER BY name")
            .bind(family_id)
            .fetch_all(&state.db)
            .await
            .map_err(internal)?;
    let tags = family_tags(&state, family_id).await?;
    let tag_ids = match view.outflow.as_ref() {
        Some(outflow) => sqlx::query_scalar(
            "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1 \
             ORDER BY tag_id",
        )
        .bind(outflow.transaction.id)
        .fetch_all(&state.db)
        .await
        .map_err(internal)?,
        None => Vec::new(),
    };
    let body = show_drawer(&Show {
        view: &view,
        categories: &categories,
        tags: &tags,
        tag_ids,
        can_switch_investment_contribution: view.investment_contribution_switchable(),
        family_date_format: None,
    });
    let path = format!("/transfers/{id}");
    Ok(page(
        &state,
        &current,
        jar,
        &path,
        &t("transfers.show.overview"),
        body,
        StatusCode::OK,
    )
    .await)
}

/// The edit a transfer form submitted (`transfer_update_params`).
fn edit_of(fields: &Fields) -> Edit {
    Edit {
        confirm: field(fields, "transfer[status]") == Some("confirmed"),
        amount: present(field(fields, "transfer[amount]")).map(decimal_or_zero),
        source_fee: present(field(fields, "transfer[source_fee_amount]")).map(decimal_or_zero),
        destination_fee: present(field(fields, "transfer[destination_fee_amount]"))
            .map(decimal_or_zero),
        category_id: sent(fields, "transfer[category_id]")
            .then(|| uuid_of(field(fields, "transfer[category_id]"))),
        notes: sent(fields, "transfer[notes]").then(|| {
            field(fields, "transfer[notes]")
                .unwrap_or_default()
                .to_string()
        }),
        investment_contribution: sent(fields, "transfer[investment_contribution]").then(|| {
            boolean(field(fields, "transfer[investment_contribution]").unwrap_or_default())
        }),
    }
}

/// The page after an update that saved nothing: back where the user was, with the reason.
fn unsaved_update(jar: SignedCookieJar, headers: &HeaderMap, alert: String) -> Response {
    let flash = Flash::alert(alert);
    if accepts_turbo_stream(headers) {
        stream_redirect_back_or_to(jar, headers, TRANSACTIONS_PATH, &flash)
    } else {
        redirect_back_or_to(jar, headers, TRANSACTIONS_PATH, &flash)
    }
}

/// The page after an update failed for a reason the user can act on, or `None` for an internal error.
fn unsaved_reason(error: &EditError) -> Option<String> {
    if error.removed() {
        Some(t("transfers.update.removed"))
    } else if error.busy() {
        Some(t("transfers.update.busy"))
    } else if matches!(error, EditError::ExchangeRate(_)) {
        Some(exchange_rate_unavailable())
    } else {
        None
    }
}

/// `PATCH /transfers/:id`: rejects the transfer when the form asks for it, otherwise saves the
/// status, fees, amount, category, notes and investment contribution.
pub async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, AppError> {
    if owned_transfer(&state, current.family.id, id)
        .await?
        .is_none()
    {
        return Ok(not_found());
    }
    let fallback = TRANSACTIONS_PATH;

    if field(&fields, "transfer[status]") == Some("rejected") {
        return match service::reject(&state.db, id).await {
            Ok(()) => Ok(if accepts_turbo_stream(&headers) {
                stream_redirect_to(&back_or(&headers, fallback))
            } else {
                let flash = Flash::notice(t("transfers.update.success"));
                redirect_back_or_to(jar, &headers, fallback, &flash)
            }),
            Err(error) => match unsaved_reason(&error) {
                Some(reason) => Ok(unsaved_update(jar, &headers, reason)),
                None => Err(internal(error)),
            },
        };
    }

    let edited = service::edit(&state.db, id, &edit_of(&fields)).await;
    if edited.is_ok() {
        crate::announce::entries_changed(
            &state,
            current.family.id,
            id,
            kernel::hooks::EntryChange::Updated,
        )
        .await;
    }
    match edited {
        Ok(()) => {
            let notice = t("transfers.update.success");
            Ok(if !accepts_turbo_stream(&headers) {
                redirect_back_or_to(jar, &headers, fallback, &Flash::notice(notice))
            } else if sent(&fields, "transfer[investment_contribution]") {
                // The switch moves the amount in or out of the page's totals, so the page reloads.
                stream_redirect_to(&back_or(&headers, fallback))
            } else {
                stream_redirect_back_or_to(jar, &headers, fallback, &Flash::notice(notice))
            })
        }
        Err(EditError::Transfer(TransferError::Invalid(_))) => {
            Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response())
        }
        Err(error) => match unsaved_reason(&error) {
            Some(reason) => Ok(unsaved_update(jar, &headers, reason)),
            None => Err(internal(error)),
        },
    }
}

/// `DELETE /transfers/:id`: rejects the transfer (Sure's `destroy` calls `reject!`).
pub async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    if owned_transfer(&state, current.family.id, id)
        .await?
        .is_none()
    {
        return Ok(not_found());
    }
    match service::reject(&state.db, id).await {
        Ok(()) => {
            let flash = Flash::notice(t("transfers.destroy.success"));
            Ok(redirect_back_or_to(
                jar,
                &headers,
                TRANSACTIONS_PATH,
                &flash,
            ))
        }
        Err(error) if error.removed() => Ok(not_found()),
        Err(error) => Err(internal(error)),
    }
}

/// `PATCH /transfers/:id/tags` with `{ "tag_ids": [...] }`: answers with the tags applied.
pub async fn update_tags(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, AppError> {
    if owned_transfer(&state, current.family.id, id)
        .await?
        .is_none()
    {
        return Ok(not_found());
    }
    let requested: Vec<Uuid> = body
        .get("tag_ids")
        .and_then(serde_json::Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(serde_json::Value::as_str)
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect()
        })
        .unwrap_or_default();
    let applied = service::update_tags(&state.db, current.family.id, id, &requested)
        .await
        .map_err(internal)?;
    Ok(Json(serde_json::json!({ "tag_ids": applied })).into_response())
}
