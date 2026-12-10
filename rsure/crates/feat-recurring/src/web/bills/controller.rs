//! `BillsController`: the index (overview, All bills, calendar and paycheck by `view`), the drawer
//! (`show`), detection and the calendar feed token. Single user: the `accessible_by` checks of Sure
//! are dropped; every query keeps `family_id`.

use std::collections::HashMap;

use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppError;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::db::Db;
use kernel::i18n::{t, t_with};
use kernel::models::{RecurringPriceChange, RecurringTransaction};
use uuid::Uuid;

use super::data;
use super::overview::{self, Notice, NoticeKind, Overview};
use super::{BILLS_PATH, ClockOverride, all, calendar, drawer, history, paycheck};
use crate::engine::occurrence_generator::{Clock, OccurrenceGenerator};
use crate::engine::paycheck_planner::{PaycheckPlanner, Period};
use crate::engine::pipeline::Pipeline;
use crate::engine::price_change;
use crate::web::bills::helper::Ctx;
use crate::web::bills_feed;
use crate::web::occurrences::{family_clock, page_with_drawer, recurring_guard, redirect};

/// Six covers a month of weekly paydays with room for a leading bridge.
pub const PAY_PERIOD_LIMIT: usize = 6;

/// The clock of the request: the family's day, or the day a test travelled to (`travel_to`).
pub fn clock_at(current: &CurrentUser, over: Option<&ClockOverride>) -> Clock {
    let travelled = over.and_then(|over| over.0.read().ok().and_then(|now| *now));
    match travelled {
        Some(now) => Clock {
            today: now.date(),
            now,
        },
        None => family_clock(current),
    }
}

/// The page's internal failure, answered as a server error.
pub(crate) fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> AppError {
    AppError(anyhow::Error::new(error))
}

/// The last value submitted for `key` in a query string (Rails keeps the last of a repeated key).
pub fn query_value(query: &[(String, String)], key: &str) -> Option<String> {
    query
        .iter()
        .rev()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.trim().to_string())
}

/// The family's currency, `USD` when it has none (`Current.family.currency`).
pub fn family_currency(current: &CurrentUser) -> String {
    current
        .family
        .currency
        .clone()
        .filter(|currency| !currency.is_empty())
        .unwrap_or_else(|| "USD".to_string())
}

/// `GET /bills`: the overview by default; `view=all`, `view=calendar` and `view=paycheck` pick the
/// other views. `view=subscriptions` is the old link and lands on All bills, filtered.
pub async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Query(query): Query<Vec<(String, String)>>,
    travel: Option<Extension<ClockOverride>>,
) -> Result<Response, AppError> {
    if let Some(response) = recurring_guard(&current, jar.clone()) {
        return Ok(response);
    }
    let clock = clock_at(&current, travel.as_ref().map(|travel| &travel.0));
    render_view(&state, &current, jar, &query, clock, None).await
}

/// The view `index` and a bill visited directly both render: the overview by default, `view=all`,
/// `view=calendar` or `view=paycheck`. `drawer_src` opens the drawer frame on arrival.
async fn render_view(
    state: &AppState,
    current: &CurrentUser,
    jar: SignedCookieJar,
    query: &[(String, String)],
    clock: Clock,
    drawer_src: Option<String>,
) -> Result<Response, AppError> {
    let view = query_value(query, "view").unwrap_or_default();
    if view == "subscriptions" {
        return Ok(redirect("/bills?q%5Bbill_type%5D=subscription&view=all"));
    }
    materialize_missing(&state.db, current, clock).await?;

    let (path, body) = match view.as_str() {
        "all" => (
            "/bills?view=all".to_string(),
            all::page(&state.db, current, query, clock).await?,
        ),
        "calendar" => (
            "/bills?view=calendar".to_string(),
            calendar::page(state, current, query, clock).await?,
        ),
        "paycheck" => (
            "/bills?view=paycheck".to_string(),
            paycheck::page(&state.db, current, query, clock).await?,
        ),
        _ => (
            BILLS_PATH.to_string(),
            overview::render(&overview_for(&state.db, current, clock).await?),
        ),
    };
    Ok(page_with_drawer(state, current, jar, &path, body, drawer_src).await)
}

/// `GET /bills/:id`: the drawer of one bill. Outside a Turbo Frame the overview renders around it.
pub async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
    Query(query): Query<Vec<(String, String)>>,
    headers: HeaderMap,
    travel: Option<Extension<ClockOverride>>,
) -> Result<Response, AppError> {
    if let Some(response) = recurring_guard(&current, jar.clone()) {
        return Ok(response);
    }
    let clock = clock_at(&current, travel.as_ref().map(|travel| &travel.0));
    let Some(series) = series_of_family(&state.db, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let occurrence =
        query_value(&query, "occurrence").and_then(|value| Uuid::parse_str(&value).ok());
    let display = query_value(&query, "display").unwrap_or_default();

    let is_frame = ui::context::turbo_frame_request_id().is_some();
    if !is_frame {
        // Outside a frame there is nothing to open the drawer into, so the bills view the URL names
        // renders around it. A redirect back to this same URL refreshes the list instead.
        let came_from = crate::web::occurrences::back_or(&headers, "") == format!("/bills/{id}");
        let drawer_src = (!came_from).then(|| drawer::drawer_src(id, occurrence));
        return render_view(&state, &current, jar, &query, clock, drawer_src).await;
    }

    if display == "history" {
        let body = history::page(&state.db, &current, &series, clock).await?;
        return Ok(crate::web::occurrences::page(
            &state,
            &current,
            jar,
            &format!("/bills/{id}"),
            body,
        )
        .await);
    }
    let body = drawer::page(&state.db, &current, &series, occurrence, clock).await?;
    Ok(crate::web::occurrences::page(&state, &current, jar, &format!("/bills/{id}"), body).await)
}

/// `GET` on a collection action (`/bills/detect`, `/bills/reset_feed_token`): Sure routes these to
/// `show`, where the action's name finds no bill, so they answer 404 and never reach the action.
pub async fn not_a_bill() -> StatusCode {
    StatusCode::NOT_FOUND
}

/// `POST /bills/detect`: runs the whole detection pipeline now, backfilling history, and lands back
/// on the overview with the count of new suggestions.
pub async fn detect(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    travel: Option<Extension<ClockOverride>>,
) -> Result<Response, AppError> {
    let family = current.family.id;
    let clock = clock_at(&current, travel.as_ref().map(|travel| &travel.0));
    let before = suggested_bill_ids(&state.db, family).await?;
    let result = Pipeline::new(&state.db, family, clock)
        .run_with_lock(true)
        .await
        .map_err(internal)?;
    let message = match result {
        None => t("bills.detect.already_running"),
        Some(_) => {
            let after = suggested_bill_ids(&state.db, family).await?;
            let found = after.iter().filter(|id| !before.contains(id)).count();
            if found > 0 {
                t_with("bills.detect.found", &[("count", &found)])
            } else {
                t("bills.detect.none_found")
            }
        }
    };
    Ok((
        flash::set(jar, &Flash::notice(message)),
        redirect(BILLS_PATH),
    )
        .into_response())
}

/// `POST /bills/reset_feed_token`: rotates the family's calendar feed token, which revokes every
/// previously shared link, and returns to the calendar.
pub async fn reset_feed_token(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
) -> Result<Response, AppError> {
    bills_feed::reset_token(&state.db, current.family.id).await?;
    let message = t("bills.reset_feed_token.done");
    Ok((
        flash::set(jar, &Flash::notice(message)),
        redirect(&format!("{BILLS_PATH}?view=calendar")),
    )
        .into_response())
}

/// The series of the current family with this id.
pub async fn series_of_family(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
) -> Result<Option<RecurringTransaction>, AppError> {
    sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1 AND family_id = $2")
        .bind(id)
        .bind(family_id)
        .fetch_optional(db)
        .await
        .map_err(internal)
}

/// IDs of the suggested series that are bills (`accessible_suggested_series`, not income).
async fn suggested_bill_ids(db: &Db, family_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    sqlx::query_scalar(
        "SELECT id FROM recurring_transactions \
         WHERE family_id = $1 AND status = 'suggested' AND bill_type <> 'income'",
    )
    .bind(family_id)
    .fetch_all(db)
    .await
    .map_err(internal)
}

/// `materialize_missing_occurrences`: an upgraded family can have series without occurrence rows.
/// Runs only while the family has no occurrence at all, as Sure's `none?` probe does.
pub async fn materialize_missing(
    db: &Db,
    current: &CurrentUser,
    clock: Clock,
) -> Result<(), AppError> {
    let family = current.family.id;
    let any: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM recurring_occurrences WHERE family_id = $1)",
    )
    .bind(family)
    .fetch_one(db)
    .await
    .map_err(internal)?;
    if any {
        return Ok(());
    }
    let series: Vec<RecurringTransaction> = sqlx::query_as(
        "SELECT * FROM recurring_transactions WHERE family_id = $1 AND status = 'active' ORDER BY created_at, id",
    )
    .bind(family)
    .fetch_all(db)
    .await
    .map_err(internal)?;
    for row in series {
        let rules = load_rules(db, row.id).await?;
        let generator = OccurrenceGenerator::new(&row, &rules).map_err(internal)?;
        let mut conn = db.acquire().await.map_err(internal)?;
        generator
            .generate(&mut conn, clock, None)
            .await
            .map_err(internal)?;
    }
    Ok(())
}

/// The recurrence rules of a series, by position.
pub async fn load_rules(
    db: &Db,
    series: Uuid,
) -> Result<Vec<kernel::models::RecurrenceRule>, AppError> {
    sqlx::query_as(
        "SELECT * FROM recurrence_rules WHERE recurring_transaction_id = $1 ORDER BY position",
    )
    .bind(series)
    .fetch_all(db)
    .await
    .map_err(internal)
}

/// Whether the family pays bills from more than one account (`bills_span_multiple_accounts?`).
pub async fn multiple_accounts(db: &Db, family_id: Uuid) -> Result<bool, AppError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT account_id) FROM recurring_transactions \
         WHERE family_id = $1 AND account_id IS NOT NULL",
    )
    .bind(family_id)
    .fetch_one(db)
    .await
    .map_err(internal)?;
    Ok(count > 1)
}

/// Every series of the family that the bills pages can name: its display name by id.
async fn display_names(
    db: &Db,
    series: &[RecurringTransaction],
) -> Result<HashMap<Uuid, String>, AppError> {
    let merchant_ids: Vec<Uuid> = series.iter().filter_map(|row| row.merchant_id).collect();
    let merchants: HashMap<Uuid, String> =
        sqlx::query_as::<_, (Uuid, String)>("SELECT id, name FROM merchants WHERE id = ANY($1)")
            .bind(&merchant_ids)
            .fetch_all(db)
            .await
            .map_err(internal)?
            .into_iter()
            .collect();
    Ok(series
        .iter()
        .map(|row| {
            let merchant = row
                .merchant_id
                .and_then(|id| merchants.get(&id))
                .map(String::as_str);
            (
                row.id,
                crate::engine::series::display_name(row, merchant)
                    .unwrap_or_default()
                    .to_string(),
            )
        })
        .collect())
}

/// `BillsController#collect_notices`: trials and renewals of active bills in the next two weeks, and
/// price changes of the last month, urgent first.
pub async fn notices(
    db: &Db,
    current: &CurrentUser,
    today: chrono::NaiveDate,
) -> Result<Vec<Notice>, AppError> {
    let family = current.family.id;
    let series: Vec<RecurringTransaction> = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT * FROM recurring_transactions WHERE family_id = $1 AND status = 'active' AND id IN ({})", data::PAYABLE_SERIES_SQL)))
    .bind(family)
    .fetch_all(db)
    .await
    .map_err(internal)?;
    let names = display_names(db, &series).await?;
    let window_end = today + chrono::Duration::days(overview::NOTICE_WINDOW_DAYS);
    let in_window =
        |date: Option<chrono::NaiveDate>| date.filter(|date| *date >= today && *date <= window_end);

    let mut notices = Vec::new();
    for row in &series {
        let name = names.get(&row.id).cloned().unwrap_or_default();
        if let Some(date) = in_window(row.trial_ends_on) {
            notices.push(Notice {
                kind: NoticeKind::Trial,
                series_id: row.id,
                series_name: name.clone(),
                date,
                today,
            });
        }
        if let Some(date) = in_window(row.renews_on) {
            notices.push(Notice {
                kind: NoticeKind::Renewal,
                series_id: row.id,
                series_name: name,
                date,
                today,
            });
        }
    }

    let ids: Vec<Uuid> = series.iter().map(|row| row.id).collect();
    let since = today - chrono::Duration::days(overview::PRICE_NOTICE_DAYS);
    let changes: Vec<RecurringPriceChange> = sqlx::query_as(
        "SELECT * FROM recurring_price_changes \
         WHERE recurring_transaction_id = ANY($1) AND effective_on >= $2 \
         ORDER BY effective_on DESC",
    )
    .bind(&ids)
    .bind(since)
    .fetch_all(db)
    .await
    .map_err(internal)?;
    for change in changes {
        notices.push(Notice {
            kind: NoticeKind::Price {
                previous: change.previous_amount,
                new: change.new_amount,
                currency: change.currency.clone(),
                percent: overview::price_percent(&change),
                material: price_change::is_material(&change),
            },
            series_id: change.recurring_transaction_id,
            series_name: names
                .get(&change.recurring_transaction_id)
                .cloned()
                .unwrap_or_default(),
            date: change.effective_on,
            today,
        });
    }
    overview::sort_notices(&mut notices);
    Ok(notices)
}

/// The paycheck plan the overview's pay-period markers come from (`[]` when none applies).
async fn paycheck_periods(db: &Db, current: &CurrentUser, today: chrono::NaiveDate) -> Vec<Period> {
    let mut planner = PaycheckPlanner::new(db, &current.family, today);
    match planner.plan(PAY_PERIOD_LIMIT).await {
        Ok(Some(periods)) => periods,
        _ => Vec::new(),
    }
}

/// Everything the overview shows, for the current family.
pub async fn overview_for(
    db: &Db,
    current: &CurrentUser,
    clock: Clock,
) -> Result<Overview, AppError> {
    let family = current.family.id;
    let currency = family_currency(current);
    let ctx = Ctx {
        today: clock.today,
        multiple_accounts: multiple_accounts(db, family).await?,
    };
    let occurrences = data::payable_occurrences(db, family, clock.today)
        .await
        .map_err(internal)?;
    let rows = data::rows_for(db, family, occurrences, clock.today, &currency)
        .await
        .map_err(internal)?;
    let periods = paycheck_periods(db, current, clock.today).await;

    let mut overview = Overview::build(rows, ctx, &currency, periods);
    overview.detected_awaiting_review = data::detected_awaiting_review(db, family)
        .await
        .map_err(internal)?;
    overview.has_history = data::has_transaction_history(db, family)
        .await
        .map_err(internal)?;
    overview.suggested_series = data::suggested_series(db, family, &kernel::i18n::current_locale())
        .await
        .map_err(internal)?;

    let listed = overview.listed_ids();
    let suggestions = data::suggested_allocations(db, family, &listed)
        .await
        .map_err(internal)?;
    overview.suggestions = suggestions
        .into_iter()
        .filter_map(|suggestion| {
            let row = overview
                .row_for(suggestion.allocation.recurring_occurrence_id)?
                .clone();
            Some((suggestion, row))
        })
        .collect();

    overview.notices = notices(db, current, clock.today).await?;
    Ok(overview)
}
