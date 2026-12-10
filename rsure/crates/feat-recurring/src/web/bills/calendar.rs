//! The calendar view (`bills/calendar.html.erb`, `GET /bills?view=calendar`): the month as a grid
//! (an agenda below md), the month's totals, and the feed links. Sure's `load_calendar` is
//! [`load`]; the chips are [`super::calendar_chip`].

use std::collections::HashMap;

use chrono::{Datelike, Duration, NaiveDate};
use kernel::AppError;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::db::Db;
use kernel::i18n::{l_date, t, t_with};
use kernel::models::RecurringOccurrence;
use kernel::money::Money;
use ui::ds::disclosure::Section;
use ui::ds::link::Link;
use ui::html::{Attrs, Html, button_to, escape, link_to};

use super::calendar_chip;
use super::controller::{family_currency, internal, load_rules, query_value};
use super::data::{self, PAYABLE_SERIES_SQL};
use super::overview;
use super::partials;
use super::row::Row;
use crate::engine::occurrence_generator::{Clock, OccurrenceGenerator};
use crate::web::bills_feed;
use kernel::models::RecurringTransaction;

/// Months past this one the calendar reaches (`CALENDAR_FORWARD_LIMIT_MONTHS`).
pub const FORWARD_LIMIT_MONTHS: u32 = 13;

/// The month the calendar shows, the grid's edges and the navigation's state.
struct Month {
    first: NaiveDate,
    end: NaiveDate,
    grid_start: NaiveDate,
    grid_end: NaiveDate,
    at_forward_limit: bool,
}

/// `GET /bills?view=calendar`.
pub async fn page(
    state: &AppState,
    current: &CurrentUser,
    query: &[(String, String)],
    clock: Clock,
) -> Result<Html, AppError> {
    let db = &state.db;
    let family = current.family.id;
    let currency = family_currency(current);
    let today = clock.today;

    let month = month_of(query, today);
    materialize_through(db, current, clock, month.grid_end, today).await?;

    let occurrences: Vec<RecurringOccurrence> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT o.* FROM recurring_occurrences o \
         WHERE o.family_id = $1 \
           AND o.recurring_transaction_id IN ({PAYABLE_SERIES_SQL}) \
           AND o.due_on BETWEEN $2 AND $3 \
         ORDER BY o.due_on, o.id"
    )))
    .bind(family)
    .bind(month.grid_start)
    .bind(month.grid_end)
    .fetch_all(db)
    .await
    .map_err(internal)?;
    let rows = data::rows_for(db, family, occurrences, today, &currency)
        .await
        .map_err(internal)?;

    let mut by_day: HashMap<NaiveDate, Vec<&Row>> = HashMap::new();
    for row in &rows {
        by_day.entry(row.occurrence.due_on).or_default().push(row);
    }
    let month_rows: Vec<&Row> = rows
        .iter()
        .filter(|row| row.occurrence.due_on >= month.first && row.occurrence.due_on <= month.end)
        .collect();
    let (expected, unconvertible) =
        overview::total_of(&month_rows, &currency, |row| row.converted_expected);
    let (paid, _) = overview::total_of(&month_rows, &currency, |row| row.converted_paid);

    let feed = bills_feed::ensure_token(db, family).await?;
    let feed_token = bills_feed::token_for(&state.config.secret_key_base, current.user.id, &feed);

    let mut body = String::new();
    body.push_str(&nav(&month, today));

    let zero = Money::new(rust_decimal::Decimal::ZERO, &currency);
    let totals = format!(
        "<div class=\"px-4 py-3 border-b border-subdued space-y-0.5\">\
           <p class=\"text-sm text-secondary privacy-sensitive\">{}</p>{}\
         </div>",
        escape(&t_with(
            "bills.calendar.month_totals",
            &[
                ("expected", &money(expected.as_ref().unwrap_or(&zero))),
                ("paid", &money(paid.as_ref().unwrap_or(&zero))),
            ]
        )),
        if unconvertible > 0 {
            format!(
                "<p class=\"text-xs text-warning\">{}</p>",
                escape(&t_with(
                    "bills.index.unconvertible",
                    &[("count", &unconvertible)]
                ))
            )
        } else {
            String::new()
        },
    );

    let grid = grid(&month, &by_day, today);
    let agenda = agenda(&month, &by_day, today);
    let feed_links = feed_links(&feed_token);

    let section = Section::new(&t("bills.index.title"), month_rows.len())
        .divided(false)
        .content(Html(format!("{totals}{grid}{agenda}{feed_links}")))
        .render();
    body.push_str(&section.0);

    Ok(Html(format!(
        "<div class=\"space-y-4 pb-6 lg:pb-12\">{}{body}</div>",
        partials::view_switcher("calendar")
    )))
}

/// The month the request names (`month=YYYY-MM`), or this month, and the grid around it.
fn month_of(query: &[(String, String)], today: NaiveDate) -> Month {
    let this_month = first_of(today);
    let requested = query_value(query, "month")
        .and_then(|value| NaiveDate::parse_from_str(&format!("{value}-01"), "%Y-%m-%d").ok())
        .map(first_of)
        .unwrap_or(this_month);
    let limit = add_months(this_month, FORWARD_LIMIT_MONTHS);
    let first = requested.min(limit);
    let end = last_of(first);
    let grid_start = first - Duration::days(i64::from(first.weekday().num_days_from_sunday()));
    let grid_end = end + Duration::days(i64::from(6 - end.weekday().num_days_from_sunday()));
    Month {
        first,
        end,
        grid_start,
        grid_end,
        at_forward_limit: first >= limit,
    }
}

/// Materializes the occurrences of every active bill through the grid's last day, when the grid
/// reaches past the rolling window (`materialize_for_calendar`).
async fn materialize_through(
    db: &Db,
    current: &CurrentUser,
    clock: Clock,
    grid_end: NaiveDate,
    today: NaiveDate,
) -> Result<(), AppError> {
    if grid_end <= today + Duration::days(89) {
        return Ok(());
    }
    let series: Vec<RecurringTransaction> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT * FROM recurring_transactions \
         WHERE family_id = $1 AND status = 'active' AND id IN ({PAYABLE_SERIES_SQL}) \
         ORDER BY created_at, id"
    )))
    .bind(current.family.id)
    .fetch_all(db)
    .await
    .map_err(internal)?;
    for row in series {
        let rules = load_rules(db, row.id).await?;
        let generator = OccurrenceGenerator::new(&row, &rules).map_err(internal)?;
        let mut conn = db.acquire().await.map_err(internal)?;
        generator
            .generate(&mut conn, clock, Some(grid_end))
            .await
            .map_err(internal)?;
    }
    Ok(())
}

/// The month's navigation: previous and next months, the title and a way back to today.
fn nav(month: &Month, today: NaiveDate) -> String {
    let previous = month.first - chrono::Months::new(1);
    let next = month.first + chrono::Months::new(1);
    let icon_link = |icon: &str, href: String, label: String| {
        Link::new()
            .icon(icon)
            .variant("ghost")
            .href(&href)
            .aria("label", &label)
            .render()
            .0
    };
    let mut out = format!(
        "<div class=\"flex items-center gap-1 min-w-0\">{}",
        icon_link(
            "chevron-left",
            format!("/bills?month={}&view=calendar", previous.format("%Y-%m")),
            t("bills.calendar.previous_month"),
        )
    );
    if !month.at_forward_limit {
        out.push_str(&icon_link(
            "chevron-right",
            format!("/bills?month={}&view=calendar", next.format("%Y-%m")),
            t("bills.calendar.next_month"),
        ));
    }
    out.push_str(&format!(
        "<h2 class=\"text-lg font-medium text-primary ml-2 truncate\">{}</h2>",
        escape(&l_date(month.first, "%B %Y"))
    ));
    if month.first != first_of(today) {
        out.push_str(
            &Link::new()
                .text(&t("bills.calendar.today"))
                .variant("ghost")
                .href("/bills?view=calendar")
                .render()
                .0,
        );
    }
    out.push_str("</div>");
    out
}

/// The month grid, from desktop up: a week of Sunday-first columns, the days around the month
/// greyed out.
fn grid(month: &Month, by_day: &HashMap<NaiveDate, Vec<&Row>>, today: NaiveDate) -> String {
    let headings: String = (0..7)
        .map(|offset| {
            format!(
                "<div class=\"px-2 py-1\">{}</div>",
                escape(&l_date(month.grid_start + Duration::days(offset), "%a"))
            )
        })
        .collect();
    let mut cells = String::new();
    let mut day = month.grid_start;
    while day <= month.grid_end {
        let in_month = day >= month.first && day <= month.end;
        let day_class = if day == today {
            "text-xs font-bold text-link"
        } else {
            "text-xs text-secondary"
        };
        let chips = chips(by_day.get(&day), today);
        cells.push_str(&format!(
            "<div class=\"bg-container min-h-24 p-1.5 space-y-1 {faded}\">\
               <p class=\"{day_class}\">{number}</p>{chips}\
             </div>",
            faded = if in_month { "" } else { "opacity-40" },
            number = day.day(),
        ));
        day += Duration::days(1);
    }
    format!(
        "<div class=\"hidden md:block p-2\">\
           <div class=\"grid grid-cols-7 text-xs font-medium text-secondary uppercase\">{headings}</div>\
           <div class=\"grid grid-cols-7 gap-px bg-alpha-black-100 theme-dark:bg-alpha-white-200 rounded-lg overflow-hidden\">{cells}</div>\
         </div>"
    )
}

/// The mobile agenda: the days of the month that have bills, not a shrunken grid.
fn agenda(month: &Month, by_day: &HashMap<NaiveDate, Vec<&Row>>, today: NaiveDate) -> String {
    let mut days = String::new();
    let mut day = month.first;
    while day <= month.end {
        if by_day.get(&day).is_some_and(|rows| !rows.is_empty()) {
            let class = if day == today {
                "text-link"
            } else {
                "text-secondary"
            };
            days.push_str(&format!(
                "<div class=\"p-3 space-y-1.5\">\
                   <p class=\"text-xs font-medium {class} uppercase\">{}</p>{}\
                 </div>",
                escape(&l_date(day, "long")),
                chips(by_day.get(&day), today),
            ));
        }
        day += Duration::days(1);
    }
    if days.is_empty() {
        days = format!(
            "<p class=\"p-4 text-sm text-secondary\">{}</p>",
            escape(&t("bills.calendar.empty_month"))
        );
    }
    format!("<div class=\"md:hidden divide-y divide-subdued\">{days}</div>")
}

/// A day's chips, the largest expected amount first.
fn chips(rows: Option<&Vec<&Row>>, today: NaiveDate) -> String {
    let Some(rows) = rows else {
        return String::new();
    };
    let mut sorted: Vec<&&Row> = rows.iter().collect();
    sorted.sort_by_key(|row| std::cmp::Reverse(row.expected));
    sorted
        .into_iter()
        .map(|row| calendar_chip::render(row, today))
        .collect()
}

/// The footer: the member's iCal link, and the reset that revokes every shared link.
fn feed_links(token: &str) -> String {
    let subscribe = link_to(
        &format!("/bills_feed/{token}"),
        &Attrs::new().set("class", "text-xs text-link hover:underline"),
        &Html(escape(&t("bills.calendar.subscribe_ical"))),
    );
    let reset = button_to(
        "/bills/reset_feed_token",
        "post",
        &Attrs::new()
            .set("class", "text-xs text-secondary hover:underline")
            .data("turbo_confirm", t("bills.reset_feed_token.confirm")),
        &Html(escape(&t("bills.calendar.reset_feed"))),
    );
    format!(
        "<div class=\"flex items-center justify-end gap-3 px-4 py-2 border-t border-subdued\">{}{}</div>",
        subscribe.0, reset.0
    )
}

fn money(amount: &Money) -> String {
    ui::helpers::format_money(Some(amount)).unwrap_or_default()
}

fn first_of(date: NaiveDate) -> NaiveDate {
    date.with_day(1).unwrap_or(date)
}

fn last_of(date: NaiveDate) -> NaiveDate {
    overview::last_day_of_month(date)
}

fn add_months(date: NaiveDate, months: u32) -> NaiveDate {
    date.checked_add_months(chrono::Months::new(months))
        .unwrap_or(date)
}
