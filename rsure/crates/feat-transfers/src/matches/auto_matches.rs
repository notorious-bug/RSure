//! Sure's `AutoMatchesController`: the list of pending auto-matched transfers in the settings layout,
//! the family-wide toggle, and the bulk confirm/reject. Single user: the admin and sharing checks are
//! gone; every query stays scoped to the family.

use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::NaiveDate;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::jobs;
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgConnection;
use ui::ds::simple::EmptyState;
use ui::html::{Html, escape};
use ui::i18n::{t, t_with};
use ui::layouts::Page;
use uuid::Uuid;

use super::http::{Fields, csrf_field, field, redirect_with, render_page, values};
use crate::auto_match::AUTO_MATCH_TRANSFERS_JOB;
use crate::helpers::{auto_match_date, auto_match_days_apart};
use crate::model::{self, TransferError};

/// Pending transfers per page (Sure's `safe_per_page`, its default).
const PER_PAGE: i64 = 20;

/// One pending transfer with both legs, as the table shows them.
#[derive(Debug, Clone, sqlx::FromRow)]
struct PendingRow {
    transfer_id: Uuid,
    outflow_entry_id: Uuid,
    inflow_entry_id: Uuid,
    outflow_name: Option<String>,
    outflow_account: Option<String>,
    outflow_merchant: Option<String>,
    outflow_amount: Decimal,
    outflow_currency: Option<String>,
    outflow_date: Option<NaiveDate>,
    inflow_name: Option<String>,
    inflow_account: Option<String>,
    inflow_merchant: Option<String>,
    inflow_amount: Decimal,
    inflow_currency: Option<String>,
    inflow_date: Option<NaiveDate>,
}

/// `GET /auto_matches`: the family's pending transfers, newest first, in the settings layout.
pub(super) async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    let page_number = field(&query, "page")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(1)
        .max(1);
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM transfers WHERE status = 'pending' AND inflow_transaction_id IN \
         (SELECT entryable_id FROM entries JOIN accounts ON accounts.id = entries.account_id \
          WHERE entries.entryable_type = 'Transaction' AND accounts.family_id = $1)",
    )
    .bind(current.family.id)
    .fetch_one(&state.db)
    .await?;
    let rows: Vec<PendingRow> = sqlx::query_as(PENDING_SQL)
        .bind(current.family.id)
        .bind(PER_PAGE)
        .bind((page_number - 1) * PER_PAGE)
        .fetch_all(&state.db)
        .await?;

    let today = chrono::Utc::now().date_naive();
    let body = index_body(&current, &rows, total, today, page_number);
    Ok(settings_page(&state, &current, &headers, body).await)
}

/// The pending transfers of the family, each with both legs and their accounts and merchants.
const PENDING_SQL: &str = "SELECT t.id AS transfer_id, \
        oe.id AS outflow_entry_id, ie.id AS inflow_entry_id, \
        oe.name AS outflow_name, oa.name AS outflow_account, om.name AS outflow_merchant, \
        oe.amount AS outflow_amount, oe.currency AS outflow_currency, oe.date AS outflow_date, \
        ie.name AS inflow_name, ia.name AS inflow_account, im.name AS inflow_merchant, \
        ie.amount AS inflow_amount, ie.currency AS inflow_currency, ie.date AS inflow_date \
     FROM transfers t \
     JOIN entries oe ON oe.entryable_type = 'Transaction' AND oe.entryable_id = t.outflow_transaction_id \
     JOIN accounts oa ON oa.id = oe.account_id \
     JOIN entries ie ON ie.entryable_type = 'Transaction' AND ie.entryable_id = t.inflow_transaction_id \
     JOIN accounts ia ON ia.id = ie.account_id \
     LEFT JOIN transactions ot ON ot.id = t.outflow_transaction_id \
     LEFT JOIN transactions it ON it.id = t.inflow_transaction_id \
     LEFT JOIN merchants om ON om.id = ot.merchant_id \
     LEFT JOIN merchants im ON im.id = it.merchant_id \
     WHERE t.status = 'pending' AND oa.family_id = $1 AND ia.family_id = $1 \
     ORDER BY t.created_at DESC \
     LIMIT $2 OFFSET $3";

/// `PATCH /auto_matches/update_settings`: turns automatic matching on or off for the family. Turning
/// it off removes the pending auto matches; turning it on schedules a scan right away.
pub(super) async fn update_settings(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let was_disabled = current.family.auto_match_transfers_disabled;
    let now_disabled = field(&fields, "auto_match_transfers_disabled") == Some("true");

    // One transaction, so a failed cleanup does not leave matching off with suggestions still pending.
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE families SET auto_match_transfers_disabled = $2, updated_at = now() WHERE id = $1",
    )
    .bind(family_id)
    .bind(now_disabled)
    .execute(&mut *tx)
    .await?;
    if !was_disabled && now_disabled {
        cleanup_pending_auto_matches(&mut tx, family_id).await?;
    }
    tx.commit().await?;

    // Re-enabling takes effect now rather than at the next sync; the family-wide scan runs in the
    // background.
    if was_disabled && !now_disabled {
        jobs::enqueue(
            &state.db,
            AUTO_MATCH_TRANSFERS_JOB,
            &json!({ "family_id": family_id }),
        )
        .await?;
    }

    let notice = Flash::notice(t("auto_matches.update_settings.settings_updated"));
    Ok(redirect_with(&headers, &state, "/auto_matches", &notice))
}

/// Destroys every pending match whose legs are both plain transactions. A suggestion that an import
/// set a kind on is not an auto-match and stays. Destroyed rather than rejected, so the pair can
/// resurface when matching is turned on again.
async fn cleanup_pending_auto_matches(
    conn: &mut PgConnection,
    family_id: Uuid,
) -> Result<(), kernel::AppError> {
    let transfer_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT t.id FROM transfers t \
         JOIN transactions it ON it.id = t.inflow_transaction_id \
         JOIN transactions ot ON ot.id = t.outflow_transaction_id \
         WHERE t.status = 'pending' AND it.kind = 'standard' AND ot.kind = 'standard' \
           AND t.inflow_transaction_id IN (SELECT entryable_id FROM entries \
               JOIN accounts ON accounts.id = entries.account_id \
               WHERE entries.entryable_type = 'Transaction' AND accounts.family_id = $1) \
           AND t.outflow_transaction_id IN (SELECT entryable_id FROM entries \
               JOIN accounts ON accounts.id = entries.account_id \
               WHERE entries.entryable_type = 'Transaction' AND accounts.family_id = $1)",
    )
    .bind(family_id)
    .fetch_all(&mut *conn)
    .await?;
    for transfer_id in transfer_ids {
        model::destroy(conn, transfer_id).await?;
    }
    Ok(())
}

/// `PATCH /auto_matches/bulk_update`: confirms or rejects the selected pending transfers. Each one is
/// re-read under a row lock, so a match another request resolved first is skipped.
pub(super) async fn bulk_update(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let status = field(&fields, "status").unwrap_or("");
    let ids: Vec<Uuid> = values(&fields, "transfer_ids[]")
        .into_iter()
        .filter(|value| !value.trim().is_empty())
        .filter_map(|value| Uuid::parse_str(value.trim()).ok())
        .collect();
    if !matches!(status, "confirmed" | "rejected") || ids.is_empty() {
        let alert = Flash::alert(t("auto_matches.bulk_update.invalid_selection"));
        return Ok(redirect_with(&headers, &state, "/auto_matches", &alert));
    }

    let pending: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM transfers WHERE status = 'pending' AND id = ANY($1) \
         AND inflow_transaction_id IN (SELECT entryable_id FROM entries \
             JOIN accounts ON accounts.id = entries.account_id \
             WHERE entries.entryable_type = 'Transaction' AND accounts.family_id = $2) \
         AND outflow_transaction_id IN (SELECT entryable_id FROM entries \
             JOIN accounts ON accounts.id = entries.account_id \
             WHERE entries.entryable_type = 'Transaction' AND accounts.family_id = $2)",
    )
    .bind(&ids)
    .bind(current.family.id)
    .fetch_all(&state.db)
    .await?;

    let mut updated = 0_usize;
    for transfer_id in pending {
        let mut tx = state.db.begin().await?;
        let still_pending: Option<String> =
            sqlx::query_scalar("SELECT status::text FROM transfers WHERE id = $1 FOR UPDATE")
                .bind(transfer_id)
                .fetch_optional(&mut *tx)
                .await?;
        if still_pending.as_deref() != Some("pending") {
            continue;
        }
        let outcome = if status == "confirmed" {
            model::confirm(&mut tx, transfer_id).await.map(|_| ())
        } else {
            model::reject(&mut tx, transfer_id).await
        };
        match outcome {
            Ok(()) => {
                tx.commit().await?;
                updated += 1;
            }
            // Removed by a concurrent action; skip it and keep going.
            Err(TransferError::NotFound) => continue,
            Err(error) => return Err(error.into()),
        }
    }

    let count = updated as i64;
    let notice = if status == "confirmed" {
        t_with(
            "auto_matches.bulk_update.bulk_confirmed",
            &[("count", &count as &dyn std::fmt::Display)],
        )
    } else {
        t_with(
            "auto_matches.bulk_update.bulk_rejected",
            &[("count", &count as &dyn std::fmt::Display)],
        )
    };
    Ok(redirect_with(
        &headers,
        &state,
        "/auto_matches",
        &Flash::notice(notice),
    ))
}

/// The page: the toggle card and the pending-transfer table with its bulk actions.
fn index_body(
    current: &CurrentUser,
    rows: &[PendingRow],
    total: i64,
    today: NaiveDate,
    page_number: i64,
) -> Html {
    let enabled = !current.family.auto_match_transfers_disabled;
    let toggle = ui::ds::controls::Toggle::new("auto_match_transfers_enabled")
        .name("toggle_display")
        .checked(enabled)
        .render();
    let list = if rows.is_empty() {
        EmptyState::new("link-2", &t("auto_matches.empty.title"))
            .description(&t("auto_matches.empty.description"))
            .render()
            .0
    } else {
        let body: String = rows.iter().map(|row| row_html(row, today)).collect();
        let pagy = ui::pagination::Pagy::new(
            u64::try_from(total).unwrap_or(0),
            u32::try_from(page_number).unwrap_or(1),
            PER_PAGE as u32,
        );
        let pagination = if pagy.last() > 1 {
            format!(
                "<div class=\"px-2 py-2\">{}</div>",
                ui::pagination::Pagination::new(pagy)
                    .path("/auto_matches")
                    .render()
            )
        } else {
            String::new()
        };
        format!(
            "<div class=\"rounded-xl bg-container-inset space-y-1 p-1\" data-controller=\"auto-match-bulk-select\">\
             <div class=\"flex items-center gap-1.5 px-4 py-2 text-xs font-medium text-secondary uppercase\">\
             <p>{title}</p><span class=\"text-subdued\">{separator}</span><p>{total}</p></div>\
             <form action=\"/auto_matches/bulk_update\" method=\"post\" data-turbo-frame=\"_top\" \
             data-action=\"submit->auto-match-bulk-select#populateIds\">\
             <input type=\"hidden\" name=\"_method\" value=\"patch\">{csrf}\
             <div class=\"hidden items-center justify-between gap-2 px-4 py-2 mb-1 rounded-lg bg-container shadow-border-xs\" \
             data-auto-match-bulk-select-target=\"bar\">\
             <p class=\"text-xs text-secondary\"><span data-auto-match-bulk-select-target=\"count\">0</span> {selected_label}</p>\
             <div class=\"flex items-center gap-2\">\
             <button type=\"submit\" name=\"status\" value=\"confirmed\" class=\"text-xs font-medium text-primary hover:underline\">{confirm_selected}</button>\
             <button type=\"submit\" name=\"status\" value=\"rejected\" class=\"text-xs font-medium text-destructive hover:underline\">{reject_selected}</button>\
             </div></div></form>\
             <div class=\"bg-container rounded-lg shadow-border-xs overflow-x-auto\"><table class=\"w-full\">\
             <thead><tr class=\"text-xs uppercase font-medium text-secondary border-b border-divider\">\
             <th class=\"text-left py-3 pl-4 pr-2 w-8\"><input type=\"checkbox\" name=\"select_all\" id=\"select_all\" value=\"1\" \
             class=\"checkbox checkbox--light\" data-auto-match-bulk-select-target=\"selectAll\" \
             data-action=\"auto-match-bulk-select#toggleAll\" aria-label=\"{select_all}\"></th>\
             <th class=\"text-left py-3 px-2\">{from}</th><th class=\"text-left py-3 px-2\">{to}</th>\
             <th class=\"text-left py-3 px-2\">{date}</th><th class=\"text-right py-3 px-2\">{actions}</th>\
             </tr></thead><tbody>{body}</tbody></table></div>{pagination}</div>",
            title = escape(&t("auto_matches.title")),
            separator = escape(&t("auto_matches.table.separator")),
            total = total,
            selected_label = escape(&t("auto_matches.bulk_actions.selected_label")),
            confirm_selected = escape(&t("auto_matches.bulk_actions.confirm_selected")),
            reject_selected = escape(&t("auto_matches.bulk_actions.reject_selected")),
            select_all = escape(&t("auto_matches.bulk_actions.select_all")),
            from = escape(&t("auto_matches.table.from")),
            to = escape(&t("auto_matches.table.to")),
            date = escape(&t("auto_matches.table.date")),
            actions = escape(&t("auto_matches.table.actions")),
            csrf = csrf_field(),
            body = body,
            pagination = pagination,
        )
    };
    Html(format!(
        "<div class=\"space-y-4 flex flex-col\">\
         <div class=\"bg-container rounded-xl shadow-border-xs p-4\"><div class=\"flex items-center justify-between\">\
         <div><p class=\"text-sm font-medium text-primary\">{enable_label}</p>\
         <p class=\"text-xs text-secondary\">{enable_description}</p></div>\
         <form action=\"/auto_matches/update_settings\" method=\"post\" data-turbo-frame=\"_top\" data-controller=\"auto-submit-form\">\
         <input type=\"hidden\" name=\"_method\" value=\"patch\">{csrf}\
         <input type=\"hidden\" name=\"auto_match_transfers_disabled\" value=\"{next_value}\" autocomplete=\"off\">{toggle}</form>\
         </div></div>\
         <div class=\"bg-container rounded-xl shadow-border-xs p-4\">{list}</div></div>",
        enable_label = escape(&t("auto_matches.settings.enable_label")),
        enable_description = escape(&t("auto_matches.settings.enable_description")),
        next_value = if enabled { "true" } else { "false" },
        csrf = csrf_field(),
        toggle = toggle.0,
        list = list,
    ))
}

/// `_pending_transfer`: one row, the two legs with their accounts, the date and the days apart, and
/// the confirm and reject buttons.
fn row_html(row: &PendingRow, today: NaiveDate) -> String {
    let outflow_currency = row.outflow_currency.as_deref().unwrap_or("USD");
    let inflow_currency = row.inflow_currency.as_deref().unwrap_or("USD");
    let outflow_amount = ui::helpers::format_money(Some(&kernel::money::Money::new(
        row.outflow_amount,
        outflow_currency,
    )))
    .unwrap_or_default();
    let inflow_amount = ui::helpers::format_money(Some(&kernel::money::Money::new(
        row.inflow_amount.abs(),
        inflow_currency,
    )))
    .unwrap_or_default();
    let merchant = |name: &Option<String>| {
        name.as_deref()
            .map(|name| format!(" • {name}"))
            .unwrap_or_default()
    };
    let date = row
        .outflow_date
        .map(|date| auto_match_date(date, today))
        .unwrap_or_default();
    let days_apart = auto_match_days_apart(row.outflow_date, row.inflow_date)
        .map(|days| {
            format!(
                "<div class=\"text-xs text-secondary whitespace-nowrap\">{}</div>",
                escape(&t_with(
                    "auto_matches.table.days_apart",
                    &[("count", &days as &dyn std::fmt::Display)]
                ))
            )
        })
        .unwrap_or_default();
    let confirm_href = format!("/transfers/{}?transfer[status]=confirmed", row.transfer_id);
    let reject_href = format!("/transfers/{}?transfer[status]=rejected", row.transfer_id);
    let buttons = format!(
        "<div class=\"flex items-center justify-end gap-2\">{confirm}{reject}</div>",
        confirm = ui::ds::button::Button::new()
            .variant("icon")
            .icon("check")
            .href(&confirm_href)
            .method("patch")
            .data("turbo", "false")
            .aria("label", t("transactions.transfer_match.confirm_match"))
            .render()
            .0,
        reject = ui::ds::button::Button::new()
            .variant("icon")
            .icon("x")
            .href(&reject_href)
            .method("patch")
            .data("turbo", "false")
            .aria("label", t("transactions.transfer_match.reject_match"))
            .render()
            .0,
    );
    format!(
        "<tr id=\"transfer_{id}\" class=\"border-b border-subdued hover:bg-surface-hover\">\
         <td class=\"py-3 pl-4 pr-2\"><input type=\"checkbox\" name=\"transfer_{id}\" id=\"transfer_{id}\" value=\"1\" \
         class=\"checkbox checkbox--light\" data-id=\"{id}\" data-auto-match-bulk-select-target=\"row\" \
         data-action=\"auto-match-bulk-select#toggleRow\"></td>\
         <td class=\"py-3 px-2 text-sm\"><a href=\"/entries/{outflow_entry}\" data-turbo-frame=\"drawer\" data-turbo-prefetch=\"false\" class=\"hover:underline\">\
         <div class=\"font-medium text-primary\">{outflow_name}</div></a>\
         <div class=\"text-xs text-secondary\">{outflow_account}{outflow_merchant}</div>\
         <div class=\"text-xs text-secondary privacy-sensitive\">{outflow_amount}</div></td>\
         <td class=\"py-3 px-2 text-sm\"><a href=\"/entries/{inflow_entry}\" data-turbo-frame=\"drawer\" data-turbo-prefetch=\"false\" class=\"hover:underline\">\
         <div class=\"font-medium text-primary\">{inflow_name}</div></a>\
         <div class=\"text-xs text-secondary\">{inflow_account}{inflow_merchant}</div>\
         <div class=\"text-xs text-secondary privacy-sensitive\">{inflow_amount}</div></td>\
         <td class=\"py-3 px-2 text-sm text-secondary\"><div class=\"whitespace-nowrap\">{date}</div>{days_apart}</td>\
         <td class=\"py-3 px-2 text-sm text-right\">{buttons}</td></tr>",
        id = row.transfer_id,
        outflow_entry = row.outflow_entry_id,
        inflow_entry = row.inflow_entry_id,
        outflow_name = escape(row.outflow_name.as_deref().unwrap_or_default()),
        outflow_account = escape(row.outflow_account.as_deref().unwrap_or_default()),
        outflow_merchant = escape(&merchant(&row.outflow_merchant)),
        outflow_amount = escape(&outflow_amount),
        inflow_name = escape(row.inflow_name.as_deref().unwrap_or_default()),
        inflow_account = escape(row.inflow_account.as_deref().unwrap_or_default()),
        inflow_merchant = escape(&merchant(&row.inflow_merchant)),
        inflow_amount = escape(&inflow_amount),
        date = escape(&date),
        days_apart = days_apart,
        buttons = buttons,
    )
}

/// The settings layout around `body`, titled `auto_matches.title`.
async fn settings_page(
    state: &AppState,
    current: &CurrentUser,
    headers: &HeaderMap,
    body: Html,
) -> Response {
    let page = Page::new(body).title(&t("auto_matches.title"));
    render_page(
        state,
        current,
        headers,
        "/auto_matches",
        page,
        StatusCode::OK,
    )
    .await
}
