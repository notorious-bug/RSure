//! The All bills view (`bills/all.html.erb`): the management table with its filters, the subscription
//! rollup that rides the subscription filter, and the subscription price changes.
//!
//! The loading mirrors `BillsController#load_all_series`: lifecycle filters, the payment-state filters
//! (read from each bill's current cycle), search, bill type and sort. Sharing checks are dropped (single
//! user); every query keeps `family_id`.

use chrono::{Duration, NaiveDate};
use kernel::AppError;
use kernel::auth::CurrentUser;
use kernel::db::Db;
use kernel::i18n::{l_date, t, t_with};
use kernel::models::{
    BillType, RecurrenceRule, RecurringPriceChange, RecurringStatus, RecurringTransaction,
};
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::ds::pill::Pill;
use ui::ds::table::{Column, Table};
use ui::helpers::format_money;
use ui::html::{Attrs, Html, escape};
use uuid::Uuid;

use super::data::rows_for;
use super::drawer::current_occurrence;
use super::helper;
use super::partials;
use super::row::Row;
use crate::engine::occurrence_generator::Clock;
use crate::engine::schedule::Schedule;
use crate::engine::series;
use crate::web::recurring_transactions::service::{all_rules, merchant_names};

/// Payment-state filters: read from the current cycle, not from a column.
const PAYMENT_FILTERS: [&str; 4] = ["overdue", "due", "partial", "paid"];
/// Lifecycle filters (`LIFECYCLE_STATUSES`): the status values each one stands for.
const LIFECYCLE_FILTERS: [&str; 2] = ["paused", "ended"];

/// `GET /bills?view=all`.
pub async fn page(
    db: &Db,
    current: &CurrentUser,
    query: &[(String, String)],
    clock: Clock,
) -> Result<Html, AppError> {
    let family = current.family.id;
    let today = clock.today;
    let search = q_value(query, "search");
    let status = q_value(query, "status");
    let bill_type = q_value(query, "bill_type");
    let sort = q_value(query, "sort");

    let mut series = family_series(db, family).await?;
    series.retain(|row| match status.as_str() {
        "paused" => matches!(
            row.status,
            RecurringStatus::Inactive | RecurringStatus::Paused
        ),
        "ended" => row.status == RecurringStatus::Ended,
        // A removed detected bill stays an ended tombstone; it is not a current bill.
        _ => row.status != RecurringStatus::Ended,
    });
    if !bill_type.is_empty() {
        series.retain(|row| bill_type_key(row.bill_type) == bill_type);
    }
    if !search.is_empty() {
        // Sure's ILIKE over the bill's own name and its merchant's name, as a literal substring.
        let needle = search.to_lowercase();
        let merchants = merchant_names(db, family).await?;
        let matches = |text: &str| text.to_lowercase().contains(&needle);
        series.retain(|row| {
            row.name.as_deref().is_some_and(&matches)
                || row
                    .merchant_id
                    .and_then(|id| merchants.get(&id))
                    .is_some_and(|name| matches(name))
        });
    }

    let mut listed: Vec<(RecurringTransaction, Option<Row>)> = Vec::new();
    if PAYMENT_FILTERS.contains(&status.as_str()) {
        for row in series {
            let Some(occurrence) = current_occurrence(db, family, row.id).await? else {
                continue;
            };
            let current = rows_for(db, family, vec![occurrence], today, &row.currency)
                .await?
                .into_iter()
                .next();
            let keep = match (&current, status.as_str()) {
                (Some(current), "overdue") => current.overdue(today),
                (Some(current), "due") => current.due(today),
                (Some(current), "partial") => current.partially_paid(),
                (Some(current), "paid") => current.paid(),
                _ => false,
            };
            if keep {
                listed.push((row, current));
            }
        }
    } else {
        for row in series {
            listed.push((row, None));
        }
    }

    match sort.as_str() {
        "name" => listed.sort_by(|a, b| {
            series_name(&a.0)
                .cmp(&series_name(&b.0))
                .then(a.0.amount.cmp(&b.0.amount))
        }),
        "amount" => listed.sort_by_key(|row| std::cmp::Reverse(row.0.amount)),
        // `order(status: :asc, next_expected_date: :asc)`: the status is a string column, so the
        // order is the stored value's, alphabetically.
        _ => listed.sort_by(|a, b| {
            a.0.status
                .as_str()
                .cmp(b.0.status.as_str())
                .then(a.0.next_expected_date.cmp(&b.0.next_expected_date))
        }),
    }

    let dismissed_hidden = listed.is_empty()
        && status.is_empty()
        && search.is_empty()
        && bill_type.is_empty()
        && has_ended(db, family).await?;

    let mut out = String::from("<div class=\"space-y-4 pb-6 lg:pb-12\">");
    out.push_str(&partials::view_switcher("all"));

    if bill_type == "subscription" {
        out.push_str(&subscription_rollup(db, family).await?);
    }

    out.push_str(
        "<div class=\"bg-container rounded-xl shadow-border-xs px-3 py-4 lg:p-4 space-y-4\">",
    );
    out.push_str(&filter_form(&search, &status, &bill_type, &sort));

    if listed.is_empty() {
        out.push_str(&if dismissed_hidden {
            format!(
                "<div class=\"text-center py-10\"><p class=\"text-primary font-medium\">{}</p>\
                 <p class=\"text-sm text-secondary\">{}</p>\
                 <a href=\"/bills?view=all&amp;q%5Bstatus%5D=ended\" data-turbo-frame=\"_top\" \
                   class=\"text-link underline focus-ring text-sm\">{}</a></div>",
                escape(&t("bills.all.no_matches_title")),
                escape(&t("bills.all.dismissed_hidden_description")),
                escape(&t("bills.all.status_filters.ended")),
            )
        } else {
            ui::ds::simple::EmptyState::new("receipt", &t("bills.all.no_matches_title"))
                .description(&t("bills.all.no_matches_description"))
                .render()
                .0
        });
    } else {
        let rules = all_rules(db, family).await?;
        let items: Vec<Listed> = listed
            .iter()
            .map(|(series, current)| Listed::new(series, current.as_ref(), &rules))
            .collect();
        out.push_str(&list(items, today));
    }
    out.push_str("</div>");

    if bill_type == "subscription" {
        out.push_str(&price_changes(db, family, today).await?);
    }

    out.push_str("</div>");
    Ok(Html(out))
}

/// The last value of a query key, trimmed to what the filter means (`params.dig(:q, key)`).
fn q_value(query: &[(String, String)], key: &str) -> String {
    let wanted = format!("q[{key}]");
    query
        .iter()
        .rev()
        .find(|(name, _)| *name == wanted)
        .map(|(_, value)| value.trim().to_string())
        .unwrap_or_default()
}

/// The series of a family that the list can see before any filter.
async fn family_series(db: &Db, family: Uuid) -> sqlx::Result<Vec<RecurringTransaction>> {
    sqlx::query_as("SELECT * FROM recurring_transactions WHERE family_id = $1")
        .bind(family)
        .fetch_all(db)
        .await
}

/// Whether the family has any ended (dismissed) bill.
async fn has_ended(db: &Db, family: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM recurring_transactions WHERE family_id = $1 AND status = 'ended')",
    )
    .bind(family)
    .fetch_one(db)
    .await
}

/// The series' name as the list shows it.
fn series_name(row: &RecurringTransaction) -> String {
    series::display_name(row, None)
        .unwrap_or_default()
        .to_string()
}

/// The stored key of a bill type (`RecurringTransaction.bill_types`).
fn bill_type_key(bill_type: BillType) -> &'static str {
    match bill_type {
        BillType::Bill => "bill",
        BillType::Subscription => "subscription",
        BillType::Installment => "installment",
        BillType::Income => "income",
        BillType::Transfer => "transfer",
        BillType::Other => "other",
    }
}

/// The filter form: search, status, bill type and sort, in the one card above the list.
fn filter_form(search: &str, status: &str, bill_type: &str, sort: &str) -> String {
    let select = |name: &str, options: Vec<(String, String)>, selected: &str| {
        let options: String = options
            .iter()
            .map(|(label, value)| {
                let mark = if value == selected { " selected" } else { "" };
                format!(
                    "<option value=\"{value}\"{mark}>{label}</option>",
                    value = escape(value),
                    label = escape(label),
                )
            })
            .collect();
        format!(
            "<select name=\"q[{name}]\" class=\"form-field__input w-auto\" \
              data-auto-submit-form-target=\"auto\">{options}</select>"
        )
    };
    let mut status_options = vec![(t("bills.all.current_bills"), String::new())];
    for key in PAYMENT_FILTERS.iter().chain(LIFECYCLE_FILTERS.iter()) {
        status_options.push((
            t(&format!("bills.all.status_filters.{key}")),
            key.to_string(),
        ));
    }
    let mut type_options = vec![(t("bills.all.any_type"), String::new())];
    for key in [
        "bill",
        "subscription",
        "installment",
        "income",
        "transfer",
        "other",
    ] {
        type_options.push((t(&format!("bills.all.types.{key}")), key.to_string()));
    }
    let sort_options = vec![
        (t("bills.all.sort_due"), String::new()),
        (t("bills.all.sort_name"), "name".to_string()),
        (t("bills.all.sort_amount"), "amount".to_string()),
    ];
    format!(
        "<form action=\"/bills\" method=\"get\" data-controller=\"auto-submit-form\" \
          class=\"flex flex-wrap items-center gap-2\">\
          <input type=\"hidden\" name=\"view\" value=\"all\">\
          <input type=\"search\" name=\"q[search]\" value=\"{search}\" \
            placeholder=\"{placeholder}\" class=\"grow max-w-xs form-field__input\" \
            data-auto-submit-form-target=\"auto\">\
          {status}{bill_type}{sort}\
        </form>",
        search = escape(search),
        placeholder = escape(&t("bills.all.search_placeholder")),
        status = select("status", status_options, status),
        bill_type = select("bill_type", type_options, bill_type),
        sort = select("sort", sort_options, sort),
    )
}

/// One listed bill with what its cells read: its row for the face and tones, and its monthly equivalent
/// (`monthly_equivalent_amount`, which is the amount itself when the schedule cannot be read).
#[derive(Clone)]
struct Listed {
    series: RecurringTransaction,
    row: Row,
    monthly: Decimal,
    one_off: bool,
}

impl Listed {
    fn new(series: &RecurringTransaction, current: Option<&Row>, rules: &[RecurrenceRule]) -> Self {
        let own: Vec<RecurrenceRule> = rules
            .iter()
            .filter(|rule| rule.recurring_transaction_id == series.id)
            .cloned()
            .collect();
        let one_off = series::one_off(series, &own);
        let amount = series.amount.abs();
        let monthly = match Schedule::from_row(series, &own) {
            Ok(schedule) => series::monthly_equivalent_amount(amount, one_off, &schedule),
            Err(_) => amount,
        };
        Listed {
            series: series.clone(),
            row: current.cloned().unwrap_or_else(|| Row::for_series(series)),
            monthly,
            one_off,
        }
    }
}

/// `bills/all.html.erb`'s list: the same rows as a phone list below `@2xl` and as the desktop table from
/// there up, the two swapped by the container width.
fn list(items: Vec<Listed>, today: NaiveDate) -> String {
    let phone: String = items.iter().map(|item| phone_row(item, today)).collect();
    format!(
        "<div class=\"@container\"><div class=\"@2xl:hidden\">{phone}</div>{table}</div>",
        table = desktop_table(items, today).0,
    )
}

/// The phone row: the face, the name over its schedule, the figure and the date or the status, with the
/// actions menu. A click anywhere on the row opens the drawer.
fn phone_row(item: &Listed, today: NaiveDate) -> String {
    let series = &item.series;
    let amount = money_text(&Money::new(series.amount.abs(), &series.currency));
    let trailing = if series.status == RecurringStatus::Active {
        format!(
            "<p class=\"text-xs text-secondary\">{}</p>",
            escape(&helper::upcoming_date(series.next_expected_date, today))
        )
    } else {
        format!("<p class=\"text-xs\">{}</p>", status_pill(series).0)
    };
    format!(
        "<div class=\"flex items-center gap-3 py-3\" data-controller=\"clickable-row\" \
          data-action=\"click->clickable-row#open\">\
          <a href=\"{href}\" data-turbo-frame=\"drawer\" data-turbo-prefetch=\"false\" \
            data-clickable-row-target=\"link\" \
            class=\"flex items-center gap-3 min-w-0 flex-1 rounded-lg focus-ring outline-offset-4\">\
            {avatar}\
            <div class=\"min-w-0 flex-1\">\
              <p class=\"text-sm font-medium {tone} truncate hover:underline\">{name}</p>\
              <p class=\"text-xs text-secondary truncate\">{subline}</p>\
            </div>\
            <div class=\"shrink-0 text-right\">\
              <p class=\"text-sm font-medium {amount_tone} privacy-sensitive\">{amount}</p>\
              {trailing}\
            </div>\
          </a>\
          <div class=\"shrink-0\">{menu}</div>\
        </div>",
        href = escape(&bill_path(series)),
        avatar = partials::series_avatar(&item.row),
        tone = helper::series_tone(&item.row),
        name = escape(&series_name(series)),
        subline = escape(&helper::series_subline(&item.row)),
        amount_tone = helper::series_amount_tone(&item.row),
        amount = escape(&amount),
        menu = partials::series_menu(&item.row).0,
    )
}

/// `DS::Table` of the All view, `@2xl` and up: name, next due, amount and the actions menu. Each row is
/// a clickable row that opens the drawer.
fn desktop_table(items: Vec<Listed>, today: NaiveDate) -> Html {
    Table::new(items)
        .column(
            Column::new(&t("bills.all.col_name"), |item: &Listed, _| {
                Html(format!(
                    "<div class=\"flex items-center gap-3 @lg:gap-4\">{avatar}\
                       <div class=\"min-w-0\">\
                         <a href=\"{href}\" data-turbo-frame=\"drawer\" data-turbo-prefetch=\"false\" \
                           data-clickable-row-target=\"link\" \
                           class=\"block truncate font-medium {tone} hover:underline\">{name}</a>\
                         <p class=\"text-xs text-secondary truncate\">{subline}</p>\
                       </div>\
                     </div>",
                    avatar = partials::series_avatar(&item.row),
                    href = escape(&bill_path(&item.series)),
                    tone = helper::series_tone(&item.row),
                    name = escape(&series_name(&item.series)),
                    subline = escape(&helper::series_subline(&item.row)),
                ))
            })
            .class("w-full max-w-0"),
        )
        .column(
            Column::new(&t("bills.all.col_next"), move |item: &Listed, _| {
                if item.series.status == RecurringStatus::Active {
                    Html::text(helper::upcoming_date(item.series.next_expected_date, today))
                } else {
                    status_pill(&item.series)
                }
            })
            .class("text-secondary"),
        )
        .column(
            Column::new(&t("bills.all.col_amount"), |item: &Listed, _| {
                let amount = money_text(&Money::new(item.series.amount.abs(), &item.series.currency));
                let mut out = format!(
                    "<span class=\"font-medium {tone}\">{amount}</span>",
                    tone = helper::series_amount_tone(&item.row),
                    amount = escape(&amount),
                );
                let plain = item.series.amount.abs();
                if !item.one_off && item.monthly != plain {
                    out.push_str(&format!(
                        "<p class=\"text-xs text-secondary\">{}</p>",
                        escape(&t_with(
                            "bills.all.monthly_equivalent",
                            &[("amount", &money_text(&Money::new(item.monthly, &item.series.currency)))],
                        )),
                    ));
                }
                Html(out)
            })
            .numeric()
            .class("privacy-sensitive"),
        )
        .column(
            Column::new(&t("bills.all.col_actions"), |item: &Listed, _| {
                partials::series_menu(&item.row)
            })
            .align("right"),
        )
        .inset()
        .label(&t("bills.views.all"))
        .class("hidden @2xl:block")
        .row_opts(|_| {
            Attrs::new()
                .data("controller", "clickable-row")
                .data("action", "click->clickable-row#open")
        })
        .render()
}

/// `DS::Pill` of a series that is not active: the status word, toned by status.
fn status_pill(series: &RecurringTransaction) -> Html {
    let tone = match series.status {
        RecurringStatus::Active => "success",
        RecurringStatus::Suggested => "warning",
        _ => "neutral",
    };
    Pill::new()
        .label(&t(&format!(
            "recurring_transactions.status.{}",
            series.status.as_str()
        )))
        .tone(tone)
        .marker(false)
        .render()
}

/// The bill's own page path (`bill_path(series)`).
fn bill_path(series: &RecurringTransaction) -> String {
    format!("/bills/{}", series.id)
}

/// A money value as the lists print it.
fn money_text(money: &Money) -> String {
    format_money(Some(money)).unwrap_or_default()
}

/// The subscription rollup: the monthly and yearly cost of the active subscriptions, and how many there
/// are. A subscription in a currency with no rate is counted, not summed.
async fn subscription_rollup(db: &Db, family: Uuid) -> Result<String, AppError> {
    let subscriptions: Vec<RecurringTransaction> = sqlx::query_as(
        "SELECT * FROM recurring_transactions WHERE family_id = $1 AND bill_type = 'subscription' \
         AND status = 'active'",
    )
    .bind(family)
    .fetch_all(db)
    .await?;
    let family_currency: String = sqlx::query_scalar("SELECT currency FROM families WHERE id = $1")
        .bind(family)
        .fetch_one(db)
        .await?;

    let mut monthly = Decimal::ZERO;
    let mut unconvertible = 0usize;
    for series in &subscriptions {
        if series.currency != family_currency {
            unconvertible += 1;
            continue;
        }
        let rules = rules_of(db, series.id).await?;
        let schedule = match Schedule::from_row(series, &rules) {
            Ok(schedule) => schedule,
            Err(_) => {
                unconvertible += 1;
                continue;
            }
        };
        let one_off = series::one_off(series, &rules);
        monthly += series::monthly_equivalent_amount(series.amount.abs(), one_off, &schedule);
    }
    let active = subscriptions.len();
    let has_monthly = active > unconvertible;
    let money = |amount: Decimal| {
        format_money(Some(&Money::new(amount, &family_currency))).unwrap_or_default()
    };
    let monthly_text = if has_monthly {
        money(monthly)
    } else {
        "–".to_string()
    };
    let annual_text = if has_monthly {
        money(monthly * Decimal::from(12))
    } else {
        "–".to_string()
    };
    let unconvertible_line = if unconvertible > 0 {
        format!(
            "<p class=\"text-xs text-warning\">{}</p>",
            escape(&t_with(
                "bills.index.unconvertible",
                &[("count", &unconvertible)]
            ))
        )
    } else {
        String::new()
    };
    Ok(format!(
        "<div class=\"grid grid-cols-1 sm:grid-cols-3 bg-container rounded-xl shadow-border-xs \
          divide-y sm:divide-y-0 sm:divide-x divide-subdued\">\
          <div class=\"p-4 space-y-1\">\
            <p class=\"text-sm text-secondary\">{monthly_label}</p>\
            <p class=\"text-primary font-medium text-xl privacy-sensitive\">{monthly_text}</p>\
            {unconvertible_line}\
          </div>\
          <div class=\"p-4 space-y-1\">\
            <p class=\"text-sm text-secondary\">{annual_label}</p>\
            <p class=\"text-primary font-medium text-xl privacy-sensitive\">{annual_text}</p>\
          </div>\
          <div class=\"p-4 space-y-1\">\
            <p class=\"text-sm text-secondary\">{active_label}</p>\
            <p class=\"text-primary font-medium text-xl\">{active}</p>\
          </div>\
        </div>",
        monthly_label = escape(&t("bills.all.subscription_monthly")),
        annual_label = escape(&t("bills.all.subscription_annual")),
        active_label = escape(&t("bills.all.subscription_active")),
    ))
}

/// The recurrence rules of a series, in position order.
async fn rules_of(db: &Db, series: Uuid) -> sqlx::Result<Vec<kernel::models::RecurrenceRule>> {
    sqlx::query_as(
        "SELECT * FROM recurrence_rules WHERE recurring_transaction_id = $1 ORDER BY position",
    )
    .bind(series)
    .fetch_all(db)
    .await
}

/// The subscription price changes of the last year, newest first (at most ten).
async fn price_changes(db: &Db, family: Uuid, today: NaiveDate) -> Result<String, AppError> {
    let since = today - Duration::days(365);
    let changes: Vec<RecurringPriceChange> = sqlx::query_as(
        "SELECT p.* FROM recurring_price_changes p \
         JOIN recurring_transactions rt ON rt.id = p.recurring_transaction_id \
         WHERE rt.family_id = $1 AND rt.bill_type = 'subscription' AND rt.status <> 'ended' \
           AND p.effective_on >= $2 ORDER BY p.effective_on DESC LIMIT 10",
    )
    .bind(family)
    .bind(since)
    .fetch_all(db)
    .await?;
    if changes.is_empty() {
        return Ok(String::new());
    }
    let mut items = String::new();
    for change in &changes {
        let series: RecurringTransaction =
            sqlx::query_as("SELECT * FROM recurring_transactions WHERE id = $1 AND family_id = $2")
                .bind(change.recurring_transaction_id)
                .bind(family)
                .fetch_one(db)
                .await?;
        let currency = series.currency.clone();
        let money = |amount: Decimal| {
            format_money(Some(&Money::new(amount, &currency))).unwrap_or_default()
        };
        let percent = if change.previous_amount > Decimal::ZERO {
            ((change.new_amount - change.previous_amount) / change.previous_amount
                * Decimal::from(100))
            .round_dp(1)
        } else {
            Decimal::ZERO
        };
        let tone = if change.new_amount > change.previous_amount {
            "text-warning"
        } else {
            "text-success"
        };
        items.push_str(&format!(
            "<div class=\"flex items-center justify-between gap-3 px-4 py-2\">\
               <div>\
                 <p class=\"text-sm text-primary\">{name}</p>\
                 <p class=\"text-xs text-secondary\">{date}</p>\
               </div>\
               <p class=\"text-sm privacy-sensitive {tone}\">{line}</p>\
             </div>",
            name = escape(&series_name(&series)),
            date = escape(&l_date(change.effective_on, "long")),
            line = escape(&t_with(
                "bills.all.subscription_price_change_line",
                &[
                    ("from", &money(change.previous_amount)),
                    ("to", &money(change.new_amount)),
                    ("percent", &percent),
                ],
            )),
        ));
    }
    Ok(format!(
        "<div class=\"bg-container rounded-xl shadow-border-xs\">\
           <h2 class=\"px-4 py-3 text-sm font-medium text-primary\">{title} \
             <span class=\"text-secondary\">{count}</span></h2>{items}</div>",
        title = escape(&t("bills.all.subscription_price_changes")),
        count = changes.len(),
    ))
}
