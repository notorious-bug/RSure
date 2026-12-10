//! The bill drawer (`bills/drawer.html.erb`): one bill's current cycle, what it costs and the verb.
//! The drawer's sections (Overview, Coming up, History, Notes) load lazily into the history frame.

use chrono::NaiveDate;
use feat_taxonomy::badges::category_badge;
use kernel::AppError;
use kernel::auth::CurrentUser;
use kernel::db::Db;
use kernel::models::{Category, RecurringOccurrence, RecurringTransaction};
use kernel::money::Money;
use ui::ds::overlays::{Dialog, DialogHeader, Menu, MenuItem};
use ui::helpers::format_money;
use ui::html::{Html, escape};
use uuid::Uuid;

use super::data::{rows_for, suggested_allocations};
use super::helper::{self, Ctx};
use super::partials;
use super::row::Row;
use crate::engine::occurrence_generator::Clock;
use crate::web::bills::controller::multiple_accounts;
use kernel::i18n::{t, t_with};

/// The drawer's frame source for a bill, as `bill_path(series, display: "drawer", occurrence:)`.
pub fn drawer_src(series: Uuid, occurrence: Option<Uuid>) -> String {
    super::partials::bill_drawer_path(series, occurrence)
}

/// `series.current_occurrence`: the first open cycle by due date, else the latest cycle.
pub async fn current_occurrence(
    db: &Db,
    family: Uuid,
    series: Uuid,
) -> sqlx::Result<Option<RecurringOccurrence>> {
    let open: Option<RecurringOccurrence> = sqlx::query_as(
        "SELECT * FROM recurring_occurrences WHERE family_id = $1 AND recurring_transaction_id = $2 \
         AND status = 'scheduled' ORDER BY due_on LIMIT 1",
    )
    .bind(family)
    .bind(series)
    .fetch_optional(db)
    .await?;
    if open.is_some() {
        return Ok(open);
    }
    sqlx::query_as(
        "SELECT * FROM recurring_occurrences WHERE family_id = $1 AND recurring_transaction_id = $2 \
         ORDER BY due_on DESC LIMIT 1",
    )
    .bind(family)
    .bind(series)
    .fetch_optional(db)
    .await
}

/// The cycle the drawer shows: the one the row was opened from when it belongs to this bill, else the
/// series' current cycle. An id from another bill resolves to the series' own cycle, never to it.
async fn drawer_occurrence(
    db: &Db,
    family: Uuid,
    series: &RecurringTransaction,
    requested: Option<Uuid>,
) -> sqlx::Result<Option<RecurringOccurrence>> {
    if let Some(id) = requested {
        let found: Option<RecurringOccurrence> = sqlx::query_as(
            "SELECT * FROM recurring_occurrences WHERE id = $1 AND recurring_transaction_id = $2 \
             AND family_id = $3",
        )
        .bind(id)
        .bind(series.id)
        .bind(family)
        .fetch_optional(db)
        .await?;
        if found.is_some() {
            return Ok(found);
        }
    }
    current_occurrence(db, family, series.id).await
}

/// The most recent paid cycle that has a confirmed payment: the one a drawer can unlink or reopen.
async fn latest_settled(
    db: &Db,
    family: Uuid,
    series: Uuid,
) -> sqlx::Result<Option<RecurringOccurrence>> {
    sqlx::query_as(
        "SELECT o.* FROM recurring_occurrences o WHERE o.family_id = $1 \
         AND o.recurring_transaction_id = $2 AND o.status = 'paid' \
         AND EXISTS (SELECT 1 FROM recurring_allocations a \
                     WHERE a.recurring_occurrence_id = o.id AND a.state = 'confirmed') \
         ORDER BY o.due_on DESC LIMIT 1",
    )
    .bind(family)
    .bind(series)
    .fetch_optional(db)
    .await
}

/// The drawer body. Work in progress.
pub async fn page(
    db: &Db,
    current: &CurrentUser,
    series: &RecurringTransaction,
    occurrence: Option<Uuid>,
    clock: Clock,
) -> Result<Html, AppError> {
    let family = current.family.id;
    let today: NaiveDate = clock.today;
    let current_cycle = drawer_occurrence(db, family, series, occurrence).await?;
    let row = match &current_cycle {
        Some(cycle) => rows_for(db, family, vec![cycle.clone()], today, &series.currency)
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let suggestion = match &current_cycle {
        Some(cycle) => suggested_allocations(db, family, &[cycle.id])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let settled = latest_settled(db, family, series.id).await?;
    let category: Option<Category> = match series.category_id {
        Some(id) => {
            sqlx::query_as("SELECT * FROM categories WHERE id = $1 AND family_id = $2")
                .bind(id)
                .bind(family)
                .fetch_optional(db)
                .await?
        }
        None => None,
    };
    let ctx = Ctx {
        today,
        multiple_accounts: multiple_accounts(db, family).await?,
    };
    let settled_link = settled.filter(|settled| {
        current_cycle
            .as_ref()
            .is_none_or(|current| current.id != settled.id)
    });

    let summary = summary(
        series,
        row.as_ref(),
        suggestion.as_ref(),
        settled_link.as_ref(),
        ctx,
    );
    let history = format!(
        "<turbo-frame id=\"history_recurring_transaction_{id}\" src=\"/bills/{id}?display=history\" \
         loading=\"lazy\" refresh=\"morph\" class=\"block\"></turbo-frame>",
        id = series.id
    );

    // The heading is custom (it carries the menu) but keeps the dialog's own title id, which the
    // dialog's `aria-labelledby` names.
    let dialog = Dialog::new().frame("drawer").responsive();
    let badge = category
        .as_ref()
        .map(|category| category_badge(category).0)
        .unwrap_or_default();
    let header = DialogHeader::new()
        .custom_header()
        .content(Html::raw(format!(
            "<div class=\"flex items-start justify-between gap-2\">\
               <div class=\"min-w-0 space-y-1.5\">\
                 {badge}\
                 <h2 id=\"{title_id}\" class=\"text-lg font-medium text-primary\">{name}</h2>\
               </div>\
               <div class=\"flex items-center gap-1 shrink-0\">{menu}{close}</div>\
             </div>",
            title_id = dialog.title_id(),
            name = escape(&series_name(series)),
            menu = header_menu(series).render().0,
            close = dialog.close_button().0,
        )));
    let body = format!("<div class=\"space-y-4\">{summary}{history}</div>");
    Ok(dialog.header(header).body(Html::raw(body)).render())
}

/// `series.display_name`: the bill's name, or its merchant's, as the row shows it.
fn series_name(series: &RecurringTransaction) -> String {
    crate::engine::series::display_name(series, None)
        .unwrap_or_default()
        .to_string()
}

/// The drawer's header menu: Edit, Pause or Resume, and Delete.
fn header_menu(series: &RecurringTransaction) -> Menu {
    let active = series.status == kernel::models::RecurringStatus::Active;
    let name = series_name(series);
    let delete_confirm = if series.bill_type == kernel::models::BillType::Income {
        t_with(
            "recurring_transactions.confirm_delete_income",
            &[("name", &name)],
        )
    } else {
        t_with("recurring_transactions.confirm_delete", &[("name", &name)])
    };
    Menu::new()
        .item(
            MenuItem::new("link")
                .text(&t("bills.show.edit"))
                .icon("pencil")
                .href(&format!("/recurring_transactions/{}/edit", series.id))
                .frame("modal"),
        )
        .item(
            MenuItem::new("button")
                .text(&if active {
                    t("recurring_transactions.actions.pause")
                } else {
                    t("recurring_transactions.actions.resume")
                })
                .icon(if active { "pause" } else { "play" })
                .href(&format!(
                    "/recurring_transactions/{}/toggle_status",
                    series.id
                ))
                .method("post")
                .frame("_top"),
        )
        .item(
            MenuItem::new("button")
                .text(&t("recurring_transactions.actions.delete"))
                .icon("trash-2")
                .href(&format!("/recurring_transactions/{}", series.id))
                .method("delete")
                .destructive()
                .frame("_top")
                .confirm(&delete_confirm),
        )
}

/// `bills/_summary`: the current cycle's figure and its progress, the schedule on one line, the state
/// chips and the verb.
fn summary(
    series: &RecurringTransaction,
    row: Option<&Row>,
    suggestion: Option<&super::data::Suggestion>,
    settled: Option<&RecurringOccurrence>,
    ctx: Ctx,
) -> Html {
    let today = ctx.today;
    let schedule = schedule_row(series, row);
    let mut out = String::from("<div class=\"space-y-4\">");
    out.push_str(&partials::cancelled_notice(&schedule).0);

    match row {
        Some(row) => {
            let paid = row.confirmed;
            let expected = row.expected;
            let headline = if row.paid() {
                t_with(
                    "bills.summary.paid_headline",
                    &[("amount", &money_text(paid, &series.currency))],
                )
            } else {
                t_with(
                    "bills.summary.remaining",
                    &[("amount", &money_text(row.remaining(), &series.currency))],
                )
            };
            let due_class = if row.overdue(today) {
                "text-destructive"
            } else {
                "text-secondary"
            };
            out.push_str(&format!(
                "<div class=\"space-y-0.5\">\
                   <p class=\"text-2xl font-medium text-primary privacy-sensitive\">{headline}</p>\
                   <p class=\"text-sm {due_class}\">\
                     <span class=\"privacy-sensitive\">{progress}</span>\
                     &middot; {due}\
                   </p>",
                headline = escape(&headline),
                progress = escape(&t_with(
                    "bills.partial_progress",
                    &[
                        ("paid", &money_text(paid, &series.currency)),
                        ("expected", &money_text(expected, &series.currency)),
                    ],
                )),
                due = escape(&helper::occurrence_due_label(row, today)),
            ));
            if helper::occurrence_amount_estimated(row) && has_amount_variance(series) {
                out.push_str(&format!(
                    "<p class=\"text-xs text-secondary privacy-sensitive\">{}</p>",
                    escape(&t_with(
                        "bills.amount_range",
                        &[
                            (
                                "min",
                                &money_text(
                                    series.expected_amount_min.unwrap_or_default(),
                                    &series.currency
                                )
                            ),
                            (
                                "max",
                                &money_text(
                                    series.expected_amount_max.unwrap_or_default(),
                                    &series.currency
                                )
                            ),
                        ],
                    ))
                ));
            }
            out.push_str("</div>");
        }
        None => {
            let prefix = if has_amount_variance(series) { "~" } else { "" };
            let next = t_with(
                "bills.detail.around",
                &[(
                    "date",
                    &helper::upcoming_date(series.next_expected_date, today),
                )],
            );
            out.push_str(&format!(
                "<div class=\"space-y-0.5\">\
                   <p class=\"text-2xl font-medium text-primary privacy-sensitive\">{prefix}{amount}</p>\
                   <p class=\"text-sm text-secondary\">{next}</p>\
                 </div>",
                amount = escape(&money_text(series.amount.abs(), &series.currency)),
                next = escape(&next),
            ));
        }
    }

    // Schedule, on one line: the words are escaped, the separators are the markup.
    let mut parts = vec![helper::frequency_label(&schedule)];
    parts.extend(helper::installment_progress_label(&schedule));
    if series.status != kernel::models::RecurringStatus::Active {
        parts.push(t(&format!(
            "recurring_transactions.status.{}",
            series.status.as_str()
        )));
    }
    parts.extend(schedule.account_name.clone());
    parts.extend(helper::autopay_label(&schedule));
    let line = parts
        .iter()
        .map(|part| escape(part))
        .collect::<Vec<_>>()
        .join(" &middot; ");
    out.push_str(&format!("<p class=\"text-xs text-secondary\">{line}</p>"));

    out.push_str(&partials::state_chips(&schedule, today).0);

    out.push_str("<div class=\"flex flex-wrap items-center gap-2 pt-1\">");
    if let Some(row) = row {
        out.push_str(&partials::row_action(row, suggestion, true, today).unwrap_or_default());
    }
    out.push_str(&partials::pay_link(&schedule).0);
    if let Some(settled) = settled {
        out.push_str(&format!(
            "<a href=\"/recurring_occurrences/{id}\" data-turbo-frame=\"drawer\" \
              class=\"inline-flex items-center gap-1 text-sm\">{text}</a>",
            id = settled.id,
            text = escape(&t("bills.manage_payments")),
        ));
    }
    out.push_str("</div></div>");
    Html(out)
}

/// The row the schedule and the state chips read: the cycle's row, or, when no cycle is open, a row of
/// the series alone whose date is its next expected one (the drawer shows the series, not a cycle).
fn schedule_row(series: &RecurringTransaction, row: Option<&Row>) -> Row {
    match row {
        Some(row) => row.clone(),
        None => Row::for_series(series),
    }
}

/// Whether the series' amount moves (`series.has_amount_variance?`).
fn has_amount_variance(series: &RecurringTransaction) -> bool {
    crate::engine::series::has_amount_variance(series)
}

/// An amount in `currency`, as the drawer prints it.
fn money_text(amount: rust_decimal::Decimal, currency: &str) -> String {
    format_money(Some(&Money::new(amount, currency))).unwrap_or_default()
}
