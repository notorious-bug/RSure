//! The pay-period marker drawn between a month's rows (`bills/_pay_period_marker.html.erb`). The
//! overview's section calls [`markers_for`], which places one marker before the first row of each
//! paycheck period inside the month, and [`render`] writes the marker.

use std::collections::HashMap;

use kernel::i18n::{l_date, t, t_with};
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::html::escape;
use uuid::Uuid;

use super::helper;
use super::row::Row;
use crate::engine::paycheck_planner::Period;

/// `bills_pay_period_markers` plus the partial: the marker markup keyed by the id of the first row
/// of each period. `counted` are the rows whose converted expected amounts make up each marker's
/// due total.
pub fn markers_for(
    rows: &[Row],
    periods: &[Period],
    counted: &[Row],
    currency: &str,
) -> HashMap<Uuid, String> {
    let bounds: Vec<(chrono::NaiveDate, chrono::NaiveDate)> = periods
        .iter()
        .map(|period| (period.starts_on, period.ends_on))
        .collect();
    helper::pay_period_markers(rows, &bounds, counted)
        .into_iter()
        .filter_map(|(occurrence, marker)| {
            let period = periods.get(marker.period)?;
            Some((occurrence, render(period, marker.due_total, currency)))
        })
        .collect()
}

/// The marker for a paycheck period: the income date, the amount due before the next payday.
pub fn render(period: &Period, due_total: Decimal, currency: &str) -> String {
    let next_payday = period.ends_on + chrono::Duration::days(1);
    let icon = if period.bridge() {
        ui::icons::Icon::new("wallet").size("sm").render().0
    } else {
        ui::icons::Icon::new("arrow-down-circle")
            .size("sm")
            .color("success")
            .render()
            .0
    };
    let label = if period.bridge() {
        format!(
            "<p class=\"text-xs font-medium text-secondary\">{}</p>",
            escape(&t("bills.pay_period.before_next_paycheck"))
        )
    } else {
        format!(
            "<p class=\"text-xs font-medium text-secondary\">{paycheck_on} \
               <span class=\"text-subdued\">&middot;</span> \
               <span class=\"text-success privacy-sensitive\">+{income}</span></p>",
            paycheck_on = escape(&t_with(
                "bills.pay_period.paycheck_on",
                &[("date", &l_date(period.starts_on, "short"))]
            )),
            income = escape(&money(period.income, currency)),
        )
    };
    let due = if due_total > Decimal::ZERO {
        format!(
            "<p class=\"@lg:ml-auto text-xs text-subdued privacy-sensitive shrink-0\">{}</p>",
            escape(&t_with(
                "bills.pay_period.due_before_date",
                &[
                    ("amount", &money(due_total, currency)),
                    ("date", &l_date(next_payday, "short")),
                ]
            )),
        )
    } else {
        String::new()
    };
    format!(
        "<div class=\"flex items-start @lg:items-center gap-2 px-4 py-2 bg-container-inset\">\
           {icon}\
           <div class=\"flex-1 min-w-0 flex flex-col @lg:flex-row @lg:items-center gap-x-2 gap-y-0.5\">\
             {label}{due}\
           </div>\
         </div>"
    )
}

fn money(amount: Decimal, currency: &str) -> String {
    ui::helpers::format_money(Some(&Money::new(amount, currency))).unwrap_or_default()
}
