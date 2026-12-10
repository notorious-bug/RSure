//! One bill's chip on the calendar (`bills/_calendar_chip.html.erb`): the expected amount and the
//! name, coloured by the state of the occurrence. Paid as expected reads green, paid at another
//! amount amber, skipped or missed is struck through, overdue is red, anything else neutral.

use kernel::models::OccurrenceStatus;
use kernel::money::Money;
use ui::html::escape;

use super::partials;
use super::row::Row;
use crate::engine::occurrence::CLOSE_EPSILON;

/// The chip's state classes.
pub fn chip_classes(row: &Row, today: chrono::NaiveDate) -> &'static str {
    if row.paid() {
        if (row.confirmed - row.expected).abs() > CLOSE_EPSILON {
            "bg-warning/10 text-warning"
        } else {
            "bg-success/10 text-success"
        }
    } else if matches!(
        row.occurrence.status,
        OccurrenceStatus::Skipped | OccurrenceStatus::Missed
    ) {
        "bg-surface-inset text-subdued line-through"
    } else if row.overdue(today) {
        "bg-destructive/10 text-destructive"
    } else {
        "bg-surface-inset text-primary"
    }
}

/// `bills/_calendar_chip`: the link that opens the occurrence in the drawer.
pub fn render(row: &Row, today: chrono::NaiveDate) -> String {
    let name = row.display_name();
    let amount =
        ui::helpers::format_money(Some(&Money::new(row.expected, &row.occurrence.currency)))
            .unwrap_or_default();
    format!(
        "<a href=\"{href}\" data-turbo-frame=\"drawer\" \
            class=\"block rounded px-1.5 py-0.5 text-xs truncate hover:opacity-80 {classes}\" \
            title=\"{title}\">\
           <span class=\"privacy-sensitive\">{amount}</span> {name}\
         </a>",
        href = escape(&partials::bill_occurrence_path(row)),
        classes = chip_classes(row, today),
        title = escape(&name),
        amount = escape(&amount),
        name = escape(&name),
    )
}
