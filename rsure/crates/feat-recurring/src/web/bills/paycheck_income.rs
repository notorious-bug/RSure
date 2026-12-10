//! The pay schedule as one line, with the income list and its edit controls behind Manage
//! (`bills/_paycheck_income.html.erb`). Dates come from occurrences, never from the stored
//! next-date column, so this and the plan always agree.

use kernel::i18n::{current_locale, l_date, t, t_with};
use kernel::models::{RecurrenceRule, RecurringStatus, RecurringTransaction};
use kernel::money::Money;
use ui::ds::disclosure::Disclosure;
use ui::ds::link::Link;
use ui::html::{Html, escape};

use super::row::Row;
use crate::engine::frequency_preset::{self, Cadence};

/// One declared income series on the page: the series, its rules, and its next arrival if any.
pub struct IncomeSeries {
    pub series: RecurringTransaction,
    pub merchant_name: Option<String>,
    pub rules: Vec<RecurrenceRule>,
    /// The series' next arrival, as a row (its expected amount and due date).
    pub next: Option<Row>,
}

/// `paycheck_income_plans?`: only an active, manually declared income defines paydays.
pub fn plans(series: &RecurringTransaction) -> bool {
    series.status == RecurringStatus::Active && series.manual
}

/// `frequency_label` of a series, from its rules.
fn frequency(income: &IncomeSeries) -> String {
    let cadence = Cadence::from_row(&income.series, &income.rules);
    frequency_preset::label(&cadence, &current_locale())
}

/// `_paycheck_income`: the summary (the headline of the next arrival) and the list per series.
pub fn render(incomes: &[IncomeSeries], headline: Option<&str>) -> String {
    let summary = format!(
        "<div class=\"flex items-baseline justify-between gap-3\">\
           <div class=\"min-w-0\">\
             <p class=\"text-xs font-medium uppercase text-secondary\">{title}</p>\
             {headline}\
           </div>\
           <span class=\"flex items-center gap-1 text-xs text-secondary shrink-0 hover:text-primary\">\
             {manage}\
             {chevron}\
           </span>\
         </div>",
        title = escape(&t("bills.paycheck.income_section_title")),
        headline = match headline {
            Some(line) => format!(
                "<p class=\"text-sm text-primary truncate mt-0.5 tabular-nums privacy-sensitive\">{}</p>",
                escape(line)
            ),
            None => format!(
                "<p class=\"text-sm text-secondary mt-0.5\">{}</p>",
                escape(&t("bills.paycheck.no_upcoming_income"))
            ),
        },
        manage = escape(&t("bills.paycheck.manage")),
        chevron = ui::icons::Icon::new("chevron-down")
            .size("sm")
            .class(
                "group-open:rotate-180 motion-safe:transition-transform motion-safe:duration-150"
            )
            .render()
            .0,
    );

    let rows: String = incomes.iter().map(row).collect();
    Disclosure::new()
        .variant("card")
        .body_class(Some("mt-3 border-t border-subdued divide-y divide-subdued"))
        .summary_content(Html(summary))
        .content(Html(rows))
        .render()
        .0
}

fn row(income: &IncomeSeries) -> String {
    let series = &income.series;
    let next_payday = income
        .next
        .as_ref()
        .map(|row| {
            format!(
                " &middot; {}",
                escape(&t_with(
                    "bills.paycheck.income_next_payday",
                    &[("date", &l_date(row.occurrence.due_on, "short"))]
                ))
            )
        })
        .unwrap_or_default();
    let excluded = if plans(series) {
        String::new()
    } else {
        let reason = if series.status == RecurringStatus::Active {
            t("bills.paycheck.income_detected")
        } else {
            t("bills.paycheck.income_paused")
        };
        format!(" &middot; {}", escape(&reason))
    };
    let amount = match &income.next {
        Some(row) => Money::new(row.expected, &row.occurrence.currency),
        None => Money::new(series.amount.abs(), &series.currency),
    };
    let edit = Link::new()
        .icon("pencil")
        .variant("icon")
        .href(&format!("/recurring_transactions/{}/edit", series.id))
        .frame("modal")
        .render();
    let name = crate::engine::series::display_name(series, income.merchant_name.as_deref())
        .unwrap_or_default()
        .to_string();
    format!(
        "<div class=\"flex items-center justify-between gap-3 py-2\">\
           <div class=\"min-w-0\">\
             <p class=\"text-sm text-primary truncate\">\
               <a href=\"/bills/{id}\" data-turbo-frame=\"drawer\" data-turbo-prefetch=\"false\" class=\"hover:underline\">{name}</a>\
             </p>\
             <p class=\"text-xs text-secondary truncate\">{frequency}{next_payday}{excluded}</p>\
           </div>\
           <div class=\"flex items-center gap-1 shrink-0\">\
             <p class=\"text-sm text-primary tabular-nums privacy-sensitive\">{amount}</p>\
             {edit}\
           </div>\
         </div>",
        id = series.id,
        name = escape(&name),
        frequency = escape(&frequency(income)),
        amount = escape(&ui::helpers::format_money(Some(&amount)).unwrap_or_default()),
        edit = edit.0,
    )
}
