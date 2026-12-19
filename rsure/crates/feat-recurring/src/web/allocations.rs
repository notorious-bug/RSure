//! `RecurringAllocationsController`: record a payment against an occurrence, unlink it, and confirm or
//! reject a matcher's suggestion. Every write goes through the engine's `Allocator`.
//!
//! Sure's `ensure_series_writable` and `annotatable?` checks are dropped: RSure is single-user, so
//! there is no account share to be read-only under and every member may annotate.

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, post};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::NaiveDate;
use kernel::AppError;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::db::Db;
use kernel::i18n::t;
use kernel::models::Entry;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::engine::allocator::{AllocateInput, Allocator, AllocatorError};
use crate::web::occurrences::controller::request_fields;
use crate::web::occurrences::{
    BILLS_PATH, back_or, family_allocation, family_clock, family_occurrence, recurring_guard,
    redirect_with_flash,
};

/// The recurring allocation routes: the nested create, and destroy, confirm and reject.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/recurring_occurrences/{id}/allocations", post(create))
        .route("/recurring_allocations/{id}", delete(destroy))
        .route("/recurring_allocations/{id}/confirm", post(confirm))
        .route("/recurring_allocations/{id}/reject", post(reject))
}

/// How a request fails: a record the family does not have (`RecordNotFound`, a 404) or an internal
/// error.
enum Failure {
    NotFound,
    Internal(AppError),
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND.into_response(),
            Self::Internal(error) => error.into_response(),
        }
    }
}

fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> Failure {
    Failure::Internal(AppError(anyhow::Error::new(error)))
}

/// `allocation_error_message`: the explanation a refused payment shows.
fn allocation_error_message(error: &AllocatorError) -> String {
    let key = match error {
        AllocatorError::AlreadyAllocated(_) => "recurring_allocations.already_allocated",
        AllocatorError::EntryExhausted(_) => "recurring_allocations.entry_exhausted",
        AllocatorError::SplitCounterpartAllocated(_) => {
            "recurring_allocations.split_counterpart_allocated"
        }
        AllocatorError::OverAllocated(_) => "recurring_allocations.over_allocation",
        AllocatorError::MissingRate(_) => "recurring_allocations.missing_rate",
        _ => "recurring_allocations.invalid",
    };
    t(key)
}

/// Whether the create action answers a failure with an alert (its `rescue` list). A unique violation
/// is the same double submit the matcher refuses, so it reads as already allocated.
fn is_refusal(error: &AllocatorError) -> bool {
    match error {
        AllocatorError::Db(sqlx::Error::Database(db_error)) => db_error.is_unique_violation(),
        AllocatorError::Db(_) => false,
        _ => true,
    }
}

/// The last value submitted for `name`, as Rails' params keep it.
fn scalar<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    fields
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// The entry of the family named by `entry_id`; `None` when the parameter is blank, `NotFound` when
/// it names no entry of the family (`Current.accessible_entries.find`).
async fn entry_in_family(
    db: &Db,
    family_id: Uuid,
    entry_id: Option<&str>,
) -> Result<Option<Entry>, Failure> {
    let Some(entry_id) = entry_id.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let entry_id = Uuid::parse_str(entry_id).map_err(|_| Failure::NotFound)?;
    let entry: Option<Entry> = sqlx::query_as(
        "SELECT e.* FROM entries e JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = $1 AND a.family_id = $2",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(db)
    .await
    .map_err(internal)?;
    entry.map(Some).ok_or(Failure::NotFound)
}

/// `params[:amount].presence` as a decimal: `None` when blank, an error when not a number.
fn amount_param(value: Option<&str>) -> Result<Option<Decimal>, ()> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(None),
        Some(value) => value.parse::<Decimal>().map(Some).map_err(|_| ()),
    }
}

/// `parse_paid_on`: an ISO date, or `None` (today) when blank. A malformed date is an error, never
/// today, because Active Record would otherwise cast it to nil.
fn paid_on_param(value: Option<&str>) -> Result<Option<NaiveDate>, ()> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(None),
        Some(value) => NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| ()),
    }
}

/// `POST /recurring_occurrences/:id/allocations`: records a payment with an entry, or an entry-less
/// one at a custom amount.
async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<Vec<(String, String)>>,
    body: Bytes,
) -> Result<Response, Failure> {
    if let Some(redirect) = recurring_guard(&current, jar.clone()) {
        return Ok(redirect);
    }
    let fields = request_fields(query, &body);
    let family_id = current.family.id;
    if family_occurrence(&state.db, family_id, id)
        .await
        .map_err(internal)?
        .is_none()
    {
        return Err(Failure::NotFound);
    }
    let entry = entry_in_family(&state.db, family_id, scalar(&fields, "entry_id")).await?;

    let (Ok(amount), Ok(paid_on)) = (
        amount_param(scalar(&fields, "amount")),
        paid_on_param(scalar(&fields, "paid_on")),
    ) else {
        let flash = Flash::alert(t("recurring_allocations.invalid"));
        return Ok(redirect_with_flash(jar, &headers, BILLS_PATH, &flash));
    };

    let result = Allocator::new(family_id, id, family_clock(&current))
        .allocate(
            &state.db,
            AllocateInput {
                entry_id: entry.as_ref().map(|entry| entry.id),
                amount,
                paid_on,
                source: None,
                cap_at_remaining: false,
                categorize: true,
            },
        )
        .await;
    let flash = match result {
        Ok(_) => Flash::notice(t("recurring_allocations.create.success")),
        Err(error) if is_refusal(&error) => Flash::alert(allocation_error_message(&error)),
        Err(error) => return Err(internal(error)),
    };
    Ok(redirect_with_flash(jar, &headers, BILLS_PATH, &flash))
}

/// `DELETE /recurring_allocations/:id`: unlinks a payment, reopening an auto-closed occurrence.
async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, Failure> {
    if let Some(redirect) = recurring_guard(&current, jar.clone()) {
        return Ok(redirect);
    }
    let allocation = family_allocation(&state.db, current.family.id, id)
        .await
        .map_err(internal)?
        .ok_or(Failure::NotFound)?;
    Allocator::new(
        current.family.id,
        allocation.recurring_occurrence_id,
        family_clock(&current),
    )
    .unallocate_and_reject(&state.db, allocation.id)
    .await
    .map_err(internal)?;
    let flash = Flash::notice(t("recurring_allocations.destroy.success"));
    Ok(redirect_with_flash(jar, &headers, BILLS_PATH, &flash))
}

/// `POST /recurring_allocations/:id/confirm`: accepts a suggestion as a real payment.
async fn confirm(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, Failure> {
    if let Some(redirect) = recurring_guard(&current, jar.clone()) {
        return Ok(redirect);
    }
    let allocation = family_allocation(&state.db, current.family.id, id)
        .await
        .map_err(internal)?
        .ok_or(Failure::NotFound)?;
    Allocator::new(
        current.family.id,
        allocation.recurring_occurrence_id,
        family_clock(&current),
    )
    .confirm_suggestion(&state.db, allocation.id, true)
    .await
    .map_err(internal)?;
    let target = back_or(&headers, BILLS_PATH);
    let flash = Flash::notice(t("recurring_allocations.confirm.success"));
    Ok(redirect_with_flash(jar, &headers, &target, &flash))
}

/// `POST /recurring_allocations/:id/reject`: dismisses a suggestion and remembers the refusal.
async fn reject(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, Failure> {
    if let Some(redirect) = recurring_guard(&current, jar.clone()) {
        return Ok(redirect);
    }
    let allocation = family_allocation(&state.db, current.family.id, id)
        .await
        .map_err(internal)?
        .ok_or(Failure::NotFound)?;
    Allocator::new(
        current.family.id,
        allocation.recurring_occurrence_id,
        family_clock(&current),
    )
    .reject_suggestion(&state.db, allocation.id)
    .await
    .map_err(internal)?;
    let target = back_or(&headers, BILLS_PATH);
    let flash = Flash::notice(t("recurring_allocations.reject.success"));
    Ok(redirect_with_flash(jar, &headers, &target, &flash))
}
