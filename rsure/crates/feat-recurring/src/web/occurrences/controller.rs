//! `RecurringOccurrencesController`: the drawer and the payment-state actions on one occurrence.
//! Each mutation answers HTML, or a Turbo Stream redirect when the form came from Turbo.

use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::NaiveDate;
use kernel::AppError;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::db::Db;
use kernel::i18n::{l_date, t, t_with};
use kernel::models::{Entry, RecurringAllocation, RecurringOccurrence, RecurringTransaction};
use rust_decimal::Decimal;
use uuid::Uuid;

use super::labels;
use super::picker::{self, Bill, Candidate, FALLBACK_SHOWN, ScanLimit};
use super::views::{self, Drawer, Payment};
use super::{
    BILLS_PATH, family_clock, family_occurrence, page, recurring_guard, redirect_with_flash,
    series_of,
};
use crate::engine::allocator::{Allocator, remaining_by_entry};
use crate::engine::occurrence;
use crate::engine::occurrence_generator::Clock;
use crate::engine::series;

/// An internal failure, answered as a server error.
pub(crate) fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> AppError {
    AppError(anyhow::Error::new(error))
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

/// The occurrence and its series when both belong to the current family.
async fn load(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
) -> Result<Option<(RecurringOccurrence, RecurringTransaction)>, AppError> {
    let Some(occurrence) = family_occurrence(db, family_id, id)
        .await
        .map_err(internal)?
    else {
        return Ok(None);
    };
    let series = series_of(db, &occurrence).await.map_err(internal)?;
    Ok(Some((occurrence, series)))
}

/// `GET /recurring_occurrences/:id`: the drawer, with its candidates.
pub async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
    Query(query): Query<Vec<(String, String)>>,
    scan_limit: Option<Extension<ScanLimit>>,
) -> Result<Response, AppError> {
    if let Some(redirect) = recurring_guard(&current, jar.clone()) {
        return Ok(redirect);
    }
    let search = query
        .iter()
        .find(|(key, _)| key == "q")
        .map(|(_, value)| value.trim().to_string())
        .unwrap_or_default();
    let scan = scan_limit.map_or(picker::RANKED_SCAN_LIMIT, |Extension(limit)| limit.0);
    let Some(drawer) = drawer_data(
        &state.db,
        current.family.id,
        family_clock(&current),
        id,
        &search,
        scan,
    )
    .await
    .map_err(AppError)?
    else {
        return Ok(not_found());
    };
    let path = views::occurrence_path(id);
    let body = views::show(&drawer);
    Ok(page(&state, &current, jar, &path, body).await)
}

/// The drawer's data for one occurrence of `family_id`: what it shows and the candidates behind it
/// (Sure's `@occurrence`, `@ranked_candidates`, `@other_entries` and `@remaining_by_entry`). `None`
/// when the occurrence is not the family's.
pub async fn drawer_data(
    db: &Db,
    family_id: Uuid,
    clock: Clock,
    id: Uuid,
    search: &str,
    scan_limit: i64,
) -> anyhow::Result<Option<Drawer>> {
    let Some((occurrence, series)) = load(db, family_id, id).await.map_err(|error| error.0)? else {
        return Ok(None);
    };
    drawer_for(db, family_id, clock, occurrence, series, search, scan_limit)
        .await
        .map(Some)
        .map_err(|error| error.0)
}

/// Everything the drawer needs, computed from the database.
async fn drawer_for(
    db: &Db,
    family_id: Uuid,
    clock: Clock,
    occurrence: RecurringOccurrence,
    series: RecurringTransaction,
    search: &str,
    scan_limit: i64,
) -> Result<Drawer, AppError> {
    let mut conn = db.acquire().await.map_err(internal)?;
    let expected = occurrence::resolve_expected_amount(&mut conn, &occurrence, &series)
        .await
        .map_err(internal)?;
    let confirmed = occurrence::confirmed_allocated(&mut conn, occurrence.id)
        .await
        .map_err(internal)?;
    drop(conn);
    let remaining = occurrence::remaining_amount(expected, confirmed);

    let allocations: Vec<RecurringAllocation> = sqlx::query_as(
        "SELECT * FROM recurring_allocations WHERE recurring_occurrence_id = $1 \
         ORDER BY paid_on, id",
    )
    .bind(occurrence.id)
    .fetch_all(db)
    .await
    .map_err(internal)?;
    let entries = entries_of(db, &allocations).await.map_err(internal)?;
    let payment = |allocation: RecurringAllocation| Payment {
        entry: allocation
            .entry_id
            .and_then(|id| entries.iter().find(|entry| entry.id == id).cloned()),
        allocation,
    };
    let suggestion = allocations
        .iter()
        .find(|allocation| allocation.state == kernel::models::AllocationState::Suggested)
        .cloned()
        .map(payment);
    let payments = allocations.into_iter().map(payment).collect();

    let bill = Bill {
        family_id,
        occurrence: &occurrence,
        series: &series,
        remaining,
        resolved: expected,
    };
    let ranked = picker::ranked(db, &bill, clock, scan_limit)
        .await
        .map_err(AppError)?;
    let fallback = picker::fallback(db, &bill, clock, search)
        .await
        .map_err(internal)?;
    let other: Vec<Candidate> = fallback
        .into_iter()
        .filter(|candidate| {
            !ranked
                .iter()
                .any(|(known, _)| known.entry.id == candidate.entry.id)
        })
        .take(FALLBACK_SHOWN)
        .collect();

    let shown: Vec<Entry> = ranked
        .iter()
        .map(|(candidate, _)| candidate.entry.clone())
        .chain(other.iter().map(|candidate| candidate.entry.clone()))
        .collect();
    let remaining_by_entry = remaining_by_entry(db, family_id, &shown)
        .await
        .map_err(internal)?;

    let tolerance = series::effective_amount_tolerance_pct(&series);
    let overpaid = occurrence::overpaid(confirmed, expected, tolerance);
    let overdue = labels::is_overdue(&occurrence, &series, clock.today);

    Ok(Drawer {
        today: clock.today,
        expected,
        confirmed,
        overdue,
        overpaid,
        payments,
        suggestion,
        query: search.to_string(),
        ranked,
        other,
        remaining_by_entry,
        occurrence,
        series,
    })
}

/// The entries the allocations link, by id.
async fn entries_of(db: &Db, allocations: &[RecurringAllocation]) -> sqlx::Result<Vec<Entry>> {
    let ids: Vec<Uuid> = allocations
        .iter()
        .filter_map(|allocation| allocation.entry_id)
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as("SELECT * FROM entries WHERE id = ANY($1)")
        .bind(ids)
        .fetch_all(db)
        .await
}

/// The flash-and-redirect every mutation answers with, to bills.
fn answer(jar: SignedCookieJar, headers: &HeaderMap, message: String, alert: bool) -> Response {
    let flash = if alert {
        Flash::alert(message)
    } else {
        Flash::notice(message)
    };
    redirect_with_flash(jar, headers, BILLS_PATH, &flash)
}

/// `POST /recurring_occurrences/:id/mark_paid`.
pub async fn mark_paid(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    if let Some(redirect) = recurring_guard(&current, jar.clone()) {
        return Ok(redirect);
    }
    if family_occurrence(&state.db, current.family.id, id)
        .await
        .map_err(internal)?
        .is_none()
    {
        return Ok(not_found());
    }
    let allocator = Allocator::new(current.family.id, id, family_clock(&current));
    allocator
        .mark_paid(&state.db, None)
        .await
        .map_err(internal)?;
    Ok(answer(
        jar,
        &headers,
        t("recurring_occurrences.mark_paid.success"),
        false,
    ))
}

/// `POST /recurring_occurrences/:id/skip`.
pub async fn skip(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    if let Some(redirect) = recurring_guard(&current, jar.clone()) {
        return Ok(redirect);
    }
    if family_occurrence(&state.db, current.family.id, id)
        .await
        .map_err(internal)?
        .is_none()
    {
        return Ok(not_found());
    }
    occurrence::skip(&state.db, current.family.id, id, family_clock(&current))
        .await
        .map_err(internal)?;
    Ok(answer(
        jar,
        &headers,
        t("recurring_occurrences.skip.success"),
        false,
    ))
}

/// `POST /recurring_occurrences/:id/reopen`.
pub async fn reopen(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    if let Some(redirect) = recurring_guard(&current, jar.clone()) {
        return Ok(redirect);
    }
    if family_occurrence(&state.db, current.family.id, id)
        .await
        .map_err(internal)?
        .is_none()
    {
        return Ok(not_found());
    }
    occurrence::reopen(&state.db, current.family.id, id, family_clock(&current))
        .await
        .map_err(internal)?;
    Ok(answer(
        jar,
        &headers,
        t("recurring_occurrences.reopen.success"),
        false,
    ))
}

/// The `until` parameter as Rails sees it: a date, an invalid value (`TypeError` on an array, or an
/// unparsable string), or missing (`ParameterMissing`).
enum Until {
    Date(NaiveDate),
    Invalid,
    Missing,
}

fn until_param(fields: &[(String, String)]) -> Until {
    if fields
        .iter()
        .any(|(key, _)| key == "until[]" || key.starts_with("until["))
    {
        return Until::Invalid;
    }
    match fields.iter().rev().find(|(key, _)| key == "until") {
        None => Until::Missing,
        Some((_, value)) => {
            NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d").map_or(Until::Invalid, Until::Date)
        }
    }
}

/// The parameters of a request: its query string, then its form body (`params:` in a Rails test).
/// The body is read raw so a request without one, as Turbo's `PATCH ?until=` is, still works.
pub(crate) fn request_fields(query: Vec<(String, String)>, body: &[u8]) -> Vec<(String, String)> {
    let mut fields = query;
    fields.extend(form_pairs(body));
    fields
}

/// `application/x-www-form-urlencoded` pairs, decoded; an empty or non-form body yields none.
fn form_pairs(body: &[u8]) -> Vec<(String, String)> {
    fn decode(text: &[u8]) -> String {
        let mut out = Vec::with_capacity(text.len());
        let mut index = 0;
        while index < text.len() {
            match text[index] {
                b'+' => out.push(b' '),
                b'%' if index + 2 < text.len() => {
                    let hex = std::str::from_utf8(&text[index + 1..index + 3]).ok();
                    match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                        Some(byte) => {
                            out.push(byte);
                            index += 2;
                        }
                        None => out.push(b'%'),
                    }
                }
                byte => out.push(byte),
            }
            index += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }
    body.split(|byte| *byte == b'&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let mut parts = pair.splitn(2, |byte| *byte == b'=');
            let key = decode(parts.next().unwrap_or_default());
            let value = decode(parts.next().unwrap_or_default());
            (key, value)
        })
        .collect()
}

/// `PATCH /recurring_occurrences/:id/snooze?until=YYYY-MM-DD`.
pub async fn snooze(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<Vec<(String, String)>>,
    body: Bytes,
) -> Result<Response, AppError> {
    if let Some(redirect) = recurring_guard(&current, jar.clone()) {
        return Ok(redirect);
    }
    let fields = request_fields(query, &body);
    if family_occurrence(&state.db, current.family.id, id)
        .await
        .map_err(internal)?
        .is_none()
    {
        return Ok(not_found());
    }
    match until_param(&fields) {
        Until::Missing => Ok(StatusCode::BAD_REQUEST.into_response()),
        Until::Invalid => Ok(answer(
            jar,
            &headers,
            t("recurring_occurrences.snooze.invalid_date"),
            true,
        )),
        Until::Date(until) => {
            occurrence::snooze(
                &state.db,
                current.family.id,
                id,
                until,
                family_clock(&current),
            )
            .await
            .map_err(internal)?;
            let message = t_with(
                "recurring_occurrences.snooze.success",
                &[("date", &l_date(until, "long"))],
            );
            Ok(answer(jar, &headers, message, false))
        }
    }
}

/// `PATCH /recurring_occurrences/:id/override_amount?amount=`: a blank amount returns the occurrence
/// to the series' amount.
pub async fn override_amount(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(fields): Query<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    if let Some(redirect) = recurring_guard(&current, jar.clone()) {
        return Ok(redirect);
    }
    if family_occurrence(&state.db, current.family.id, id)
        .await
        .map_err(internal)?
        .is_none()
    {
        return Ok(not_found());
    }
    let amount = fields
        .iter()
        .rev()
        .find(|(key, _)| key == "amount")
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
        .map(|value| value.parse::<Decimal>().unwrap_or(Decimal::ZERO));
    occurrence::override_amount(
        &state.db,
        current.family.id,
        id,
        amount,
        family_clock(&current),
    )
    .await
    .map_err(internal)?;
    Ok(answer(
        jar,
        &headers,
        t("recurring_occurrences.override_amount.success"),
        false,
    ))
}
