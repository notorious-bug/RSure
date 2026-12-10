//! One bill as a ledger line in the paycheck views (`bills/_paycheck_item.html.erb`): the due date in
//! a fixed column, the name, the share and, for a reserved line, the whole bill it is a slice of.

use chrono::NaiveDate;
use kernel::i18n::{l_date, t, t_with};
use kernel::models::RecurringStatus;
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::html::escape;

use crate::engine::occurrence;
use crate::engine::paycheck_planner::{Item, PlanOccurrence};

/// `item.occurrence.overdue?`: past its grace, on an active series.
pub fn overdue(occurrence: &PlanOccurrence, today: NaiveDate) -> bool {
    let series = &occurrence.series;
    let row = &occurrence.occurrence;
    let state = occurrence::derived_state(
        row.status,
        row.due_on,
        row.snoozed_until,
        series.notify_days_before,
        series.overdue_grace_days,
        today,
    );
    occurrence::is_overdue(series.status == RecurringStatus::Active, state)
}

/// `_paycheck_item`: one line. `reserved` lines name the bill's whole remaining amount.
pub fn render(item: &Item, currency: &str, reserved: bool, today: NaiveDate) -> String {
    let occurrence = &item.occurrence;
    let is_overdue = overdue(occurrence, today);
    let date_class = if is_overdue {
        "text-destructive"
    } else {
        "text-secondary"
    };
    let of_total = if reserved && item.remaining_total > item.share {
        format!(
            "<span class=\"text-xs text-subdued privacy-sensitive\">{}</span>",
            escape(&t_with(
                "bills.paycheck.of_total",
                &[("amount", &money(item.remaining_total, currency))]
            ))
        )
    } else {
        String::new()
    };
    let overdue_mark = if is_overdue {
        format!(
            "<span class=\"shrink-0 text-xs text-destructive\" data-paycheck-overdue>{}</span>",
            escape(&t("bills.paycheck.item_overdue"))
        )
    } else {
        String::new()
    };
    format!(
        "<div class=\"flex items-baseline gap-3 py-1\" data-paycheck-item>\
           <span class=\"w-14 shrink-0 text-xs tabular-nums {date_class}\" data-paycheck-item-date>{date}</span>\
           <span class=\"min-w-0 flex-1 truncate\">\
             <a href=\"{href}\" data-turbo-frame=\"drawer\" class=\"text-sm text-primary hover:underline\">{name}</a>\
             {of_total}\
           </span>\
           {overdue_mark}\
           <span class=\"text-sm text-primary privacy-sensitive shrink-0 tabular-nums\">{share}</span>\
         </div>",
        date = escape(&l_date(occurrence.effective_due_on(), "short")),
        href = escape(&format!(
            "/recurring_occurrences/{}",
            occurrence.occurrence.id
        )),
        name = escape(&occurrence.display_name().unwrap_or_default()),
        share = escape(&money(item.share, currency)),
    )
}

fn money(amount: Decimal, currency: &str) -> String {
    ui::helpers::format_money(Some(&Money::new(amount, currency))).unwrap_or_default()
}
