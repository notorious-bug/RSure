//! Sure's `loans/tabs/_payments_table`: a loan's repayments as a design-system table. Rows on or
//! before `as_of` are shaded as past.

use chrono::NaiveDate;
use ui::ds::table::{Column, Table};
use ui::html::Html;
use ui::i18n::t;

use super::money_text;
use crate::engine::amortization_schedule::Payment;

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
