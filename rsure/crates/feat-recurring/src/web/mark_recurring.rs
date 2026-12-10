//! `mark_as_recurring` on a transaction and on a transfer (Sure's `TransactionsController` and
//! `TransfersController`). The check runs under the entry lock the allocator takes, so a second
//! submission cannot create the same series twice.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppError;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::db::{self, Db};
use kernel::i18n::t;
use uuid::Uuid;

use crate::engine::allocator::entry_lock_id;
use crate::engine::series_create::{self, SeriesError};
use crate::web::recurring_transactions::service;
use crate::web::recurring_transactions::{back_or, clock_for, internal, not_found, redirect};

/// Sure's `transactions_path`, the fallback when the referer is unknown.
const TRANSACTIONS_PATH: &str = "/transactions";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/transactions/{id}/mark_as_recurring",
            post(mark_transaction),
        )
        .route("/transfers/{id}/mark_as_recurring", post(mark_transfer))
}

/// `TransactionsController#mark_as_recurring`: creates a series from the transaction, unless a
/// series already covers it or the same identity exists.
async fn mark_transaction(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let db = &state.db;
    let family_id = current.family.id;
    let Some(entry) = service::entry_of_owned_transaction(db, family_id, id)
        .await
        .map_err(internal)?
    else {
        return Ok(not_found());
    };

    let blocked = blocked_message(db, entry.id, id).await?;
    if let Some(message) = blocked {
        return Ok(alert_and_back(jar, &headers, message));
    }

    let clock = clock_for(&current);
    match series_create::create_from_transaction(db, clock, id).await {
        Ok(_) => Ok(notice_and_back(
            jar,
            &headers,
            t("recurring_transactions.marked_as_recurring"),
        )),
        Err(error) => {
            tracing::error!(%error, "transactions#mark_as_recurring failed");
            Ok(alert_and_back(
                jar,
                &headers,
                t("recurring_transactions.unexpected_error"),
            ))
        }
    }
}

/// `mark_recurring_blocked_message`, read under the entry lock. The lock is released before the
/// create, as the dialog does, since the create takes its own connection.
async fn blocked_message(
    db: &Db,
    entry_id: Uuid,
    transaction_id: Uuid,
) -> Result<Option<String>, AppError> {
    let mut tx = db.begin().await.map_err(internal)?;
    if let Some(row) = service::entry_row(db, entry_id).await.map_err(internal)? {
        db::advisory_xact_lock_ints(
            &mut tx,
            kernel::db::lock_namespace::RECURRING_ENTRY,
            entry_lock_id(&row),
        )
        .await
        .map_err(internal)?;
    }
    let covered = series_create::covering_in_db(db, entry_id)
        .await
        .map_err(|error: SeriesError| internal(error))?
        .is_some();
    let taken = !covered
        && series_create::identity_taken_by_in_db(db, transaction_id)
            .await
            .map_err(internal)?
            .is_some();
    tx.commit().await.map_err(internal)?;

    Ok(if covered {
        Some(t("recurring_transactions.already_covered"))
    } else if taken {
        Some(t("recurring_transactions.already_exists"))
    } else {
        None
    })
}

/// `TransfersController#mark_as_recurring`: a transfer between two accounts becomes a recurring
/// transfer, unless the account pair already has one.
async fn mark_transfer(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let db = &state.db;
    let family = &current.family;
    if family.recurring_transactions_disabled {
        return Ok(alert_and_back(
            jar,
            &headers,
            t("recurring_transactions.transfer_feature_disabled"),
        ));
    }
    let Some(legs) = service::transfer_accounts(db, family.id, id)
        .await
        .map_err(internal)?
    else {
        return Ok(not_found());
    };
    if legs.from.is_none() || legs.to.is_none() {
        return Ok(alert_and_back(
            jar,
            &headers,
            t("recurring_transactions.unexpected_error"),
        ));
    }
    if series_create::transfer_series_in_db(db, id)
        .await
        .map_err(internal)?
        .is_some()
    {
        return Ok(alert_and_back(
            jar,
            &headers,
            t("recurring_transactions.transfer_already_exists"),
        ));
    }

    let clock = clock_for(&current);
    match series_create::create_from_transfer(db, clock, id).await {
        Ok(_) => Ok(notice_and_back(
            jar,
            &headers,
            t("recurring_transactions.transfer_marked_as_recurring"),
        )),
        Err(error) => {
            tracing::error!(%error, "transfers#mark_as_recurring failed");
            Ok(alert_and_back(
                jar,
                &headers,
                t("recurring_transactions.unexpected_error"),
            ))
        }
    }
}

fn notice_and_back(jar: SignedCookieJar, headers: &HeaderMap, message: String) -> Response {
    let jar = flash::set(jar, &Flash::notice(message));
    (jar, redirect(&back_or(headers, TRANSACTIONS_PATH))).into_response()
}

fn alert_and_back(jar: SignedCookieJar, headers: &HeaderMap, message: String) -> Response {
    let jar = flash::set(jar, &Flash::alert(message));
    (jar, redirect(&back_or(headers, TRANSACTIONS_PATH))).into_response()
}
/// What the transaction page's "mark as recurring" panel shows: the subtitle and button state the
/// host computed, and whether the bills dialog link is offered (`preview_features_enabled?`).
pub struct PanelView<'a> {
    pub entry_id: Uuid,
    pub subtitle: &'a str,
    pub subtitle_class: &'a str,
    pub href: &'a str,
    pub disabled: bool,
    pub title: Option<&'a str>,
    pub button_class: &'a str,
    pub preview_features_enabled: bool,
}

/// `transactions/_mark_recurring.html.erb`. The transaction page mounts it, since that page lives
/// in the entries crate, which this crate depends on rather than the other way round.
pub fn panel(view: &PanelView<'_>) -> ui::html::Html {
    use ui::html::escape;

    let dom_id = format!("mark_recurring_entry_{}", view.entry_id);
    let disabled = if view.disabled { " disabled" } else { "" };
    let title = view
        .title
        .map(|title| format!(" title=\"{}\"", escape(title)))
        .unwrap_or_default();
    let bills_link = if view.preview_features_enabled {
        format!(
            "<a href=\"/recurring_transactions/new?entry_id={id}\" data-turbo-frame=\"modal\" class=\"inline-flex items-center gap-1 text-sm text-primary underline\">{label}</a>",
            id = view.entry_id,
            label = escape(&t("transactions.show.create_bill")),
        )
    } else {
        String::new()
    };
    ui::html::Html(format!(
        "<div class=\"flex items-center justify-between gap-2 p-3\" id=\"{dom_id}\"><div class=\"text-sm space-y-1\"><h4 class=\"text-primary\">{heading}</h4><p class=\"{subtitle_class}\">{subtitle}</p></div><div class=\"flex items-center gap-2\"><form action=\"{href}\" method=\"post\" data-turbo-frame=\"_top\"><button type=\"submit\" class=\"{button_class}\"{disabled}{title}>{button}</button></form>{bills_link}</div></div>",
        dom_id = dom_id,
        heading = escape(&t("transactions.show.mark_recurring_title")),
        subtitle_class = escape(view.subtitle_class),
        subtitle = escape(view.subtitle),
        href = escape(view.href),
        button_class = escape(view.button_class),
        button = escape(&t("transactions.show.mark_recurring")),
    ))
}
