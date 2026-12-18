//! Sure's `loans/tabs/_payments_table`: a loan's repayments as a design-system table. Rows on or
//! before `as_of` are shaded as past.

use chrono::NaiveDate;
use ui::ds::table::{Column, Table};
use ui::html::Html;
use ui::i18n::t;

use super::money_text;
use crate::engine::amortization_schedule::Payment;
use crate::engine::payoff_projection::RevisedRow;

/// The revised schedule of the Extra repayments tab: the Schedule's columns with the period's extra
/// inserted after the payment it rides on. Rows on or before `as_of` are shaded as past.
pub fn render_revised(rows: &[RevisedRow], label: &str, as_of: NaiveDate) -> String {
    Table::new(rows.to_vec())
        .sticky_header()
        .label(label)
        .row_class(move |row: &RevisedRow| {
            (row.date <= as_of).then(|| "bg-container-inset".to_string())
        })
        .column(
            Column::new(&t("loans.tabs.schedule.number"), |row: &RevisedRow, _| {
                Html::text(row.number.to_string())
            })
            .class("text-secondary tabular-nums"),
        )
        .column(Column::new(
            &t("loans.tabs.schedule.date"),
            |row: &RevisedRow, _| Html::text(kernel::i18n::l_date(row.date, "long")),
        ))
        .column(
            Column::new(&t("loans.tabs.schedule.payment"), |row: &RevisedRow, _| {
                Html::text(money_text(Some(row.payment)))
            })
            .numeric()
            .class("privacy-sensitive"),
        )
        .column(
            Column::new(
                &t("loans.tabs.extra_repayments.extra"),
                |row: &RevisedRow, _| Html::text(money_text(Some(row.extra))),
            )
            .numeric()
            .class("privacy-sensitive"),
        )
        .column(
            Column::new(
                &t("loans.tabs.schedule.principal"),
                |row: &RevisedRow, _| Html::text(money_text(Some(row.principal))),
            )
            .numeric()
            .class("privacy-sensitive"),
        )
        .column(
            Column::new(&t("loans.tabs.schedule.interest"), |row: &RevisedRow, _| {
                Html::text(money_text(Some(row.interest)))
            })
            .numeric()
            .class("text-secondary privacy-sensitive"),
        )
        .column(
            Column::new(
                &t("loans.tabs.schedule.remaining_balance"),
                |row: &RevisedRow, _| Html::text(money_text(Some(row.ending_balance))),
            )
            .numeric()
            .class("privacy-sensitive"),
        )
        .render()
        .0
}

pub fn render(payments: &[Payment], label: &str, as_of: NaiveDate) -> String {
    Table::new(payments.to_vec())
        .sticky_header()
        .label(label)
        .row_class(move |payment: &Payment| {
            (payment.date <= as_of).then(|| "bg-container-inset".to_string())
        })
        .column(
            Column::new(&t("loans.tabs.schedule.number"), |payment: &Payment, _| {
                Html::text(payment.number.to_string())
            })
            .class("text-secondary tabular-nums"),
        )
        .column(Column::new(
            &t("loans.tabs.schedule.date"),
            |payment: &Payment, _| Html::text(kernel::i18n::l_date(payment.date, "long")),
        ))
        .column(
            Column::new(&t("loans.tabs.schedule.payment"), |payment: &Payment, _| {
                Html::text(money_text(Some(payment.payment)))
            })
            .numeric()
            .class("privacy-sensitive"),
        )
        .column(
            Column::new(
                &t("loans.tabs.schedule.principal"),
                |payment: &Payment, _| Html::text(money_text(Some(payment.principal))),
            )
            .numeric()
            .class("privacy-sensitive"),
        )
        .column(
            Column::new(
                &t("loans.tabs.schedule.interest"),
                |payment: &Payment, _| Html::text(money_text(Some(payment.interest))),
            )
            .numeric()
            .class("text-secondary privacy-sensitive"),
        )
        .column(
            Column::new(
                &t("loans.tabs.schedule.remaining_balance"),
                |payment: &Payment, _| Html::text(money_text(Some(payment.ending_balance))),
            )
            .numeric()
            .class("privacy-sensitive"),
        )
        .render()
        .0
}
