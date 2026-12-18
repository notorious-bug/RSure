//! Sure's `loans/tabs/_repayment_progress`: the repayment ring, the instalment the borrower is on,
//! and the principal and interest paid so far. Each card shows only when its figure can be measured.

use chrono::NaiveDate;
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::ds::simple::{Card, DetailRow};
use ui::html::{Html, escape};
use ui::i18n::{t, t_with};

use super::{money_text, percentage_of};
use crate::engine::paid_breakdown::PaidBreakdown;
use crate::loan::Loan;

/// The progress row above the Overview's edit link. `paid` is the loan's paid breakdown for
/// `as_of`, already gated on the viewer's preview features.
pub fn render(loan: &Loan, as_of: NaiveDate, paid: Option<&PaidBreakdown>) -> String {
    let segments = loan.to_donut_segments_json();
    let breakdown = loan.payment_breakdown(None, as_of);
    let show_paid = paid.is_some_and(|paid| paid.total().amount() > Decimal::ZERO);
    let column_count = [segments.is_some(), breakdown.is_some(), show_paid]
        .iter()
        .filter(|shown| **shown)
        .count();
    if column_count == 0 {
        return String::new();
    }
    let grid = match column_count {
        1 => "md:grid-cols-1",
        2 => "md:grid-cols-2",
        _ => "md:grid-cols-3",
    };

    let mut cards = String::new();
    if let (Some(segments), Some(ratio)) = (segments, loan.balance_paid_ratio()) {
        let original = money_text(loan.original_balance());
        cards.push_str(
            &Card::new()
                .content(Html(format!(
                    "<p class=\"text-sm text-secondary mb-2\">{repaid}</p>\
                     <div class=\"relative h-40\" data-controller=\"donut-chart\" \
                          data-donut-chart-segments-value=\"{segments}\" \
                          data-donut-chart-overage-segment-id-value=\"paid\">\
                     <div data-donut-chart-target=\"chartContainer\" class=\"absolute inset-0 pointer-events-none\"></div>\
                     <div data-donut-chart-target=\"contentContainer\" class=\"flex justify-center items-center h-full\">\
                     <div data-donut-chart-target=\"defaultContent\" class=\"flex flex-col items-center\">\
                     <p class=\"text-3xl font-medium text-primary privacy-sensitive\">{percent}</p>\
                     <p class=\"text-sm text-secondary privacy-sensitive\">{of_original}</p>\
                     </div></div></div>",
                    repaid = t("loans.tabs.repayment_progress.repaid"),
                    segments = escape(&segments),
                    percent = percentage_of(ratio * 100.0, 0),
                    of_original = escape(&t_with(
                        "loans.tabs.repayment_progress.of_original",
                        &[("amount", &original as &dyn std::fmt::Display)],
                    )),
                )))
                .render()
                .0,
        );
    }

    if let Some(breakdown) = breakdown {
        let instalment = t_with(
            "loans.tabs.repayment_progress.instalment",
            &[
                ("number", &breakdown.number as &dyn std::fmt::Display),
                (
                    "date",
                    &kernel::i18n::l_date(breakdown.date, "long") as &dyn std::fmt::Display,
                ),
            ],
        );
        let mut rows = String::new();
        let parts = [
            ("principal", breakdown.principal, breakdown.ratios.principal),
            ("interest", breakdown.interest, breakdown.ratios.interest),
            ("insurance", breakdown.insurance, breakdown.ratios.insurance),
        ];
        for (part, amount, ratio) in parts {
            if part == "insurance" && amount.amount().is_zero() {
                continue;
            }
            rows.push_str(&value_row(
                &t(&format!("loans.tabs.repayment_progress.{part}")),
                &amount_with_share(amount, ratio),
                "privacy-sensitive tabular-nums",
                None,
            ));
        }
        rows.push_str(&value_row(
            &t("loans.tabs.repayment_progress.total"),
            &money_text(Some(breakdown.total)),
            "font-medium privacy-sensitive tabular-nums",
            Some("pt-2 border-t border-primary"),
        ));
        cards.push_str(
            &Card::new()
                .content(Html(format!(
                    "<p class=\"text-sm text-secondary mb-2\">{}</p>\
                     <dl class=\"space-y-2\">{rows}</dl>",
                    escape(&instalment),
                )))
                .render()
                .0,
        );
    }

    if let Some(paid) = paid.filter(|paid| paid.total().amount() > Decimal::ZERO) {
        let mut rows = String::new();
        rows.push_str(&value_row(
            &t("loans.tabs.repayment_progress.principal"),
            &amount_with_share(paid.principal(), paid.ratios().principal),
            "privacy-sensitive tabular-nums",
            None,
        ));
        rows.push_str(&value_row(
            &t("loans.tabs.repayment_progress.interest"),
            &amount_with_share(paid.interest(), paid.ratios().interest),
            "privacy-sensitive tabular-nums",
            None,
        ));
        rows.push_str(&value_row(
            &t("loans.tabs.repayment_progress.principal_and_interest"),
            &money_text(Some(paid.total())),
            "font-medium privacy-sensitive tabular-nums",
            Some("pt-2 border-t border-primary"),
        ));
        let mut notes = String::new();
        if paid.incomplete() {
            notes.push_str(&format!(
                "<p class=\"text-xs text-secondary mt-2\">{}</p>",
                t("loans.tabs.repayment_progress.incomplete_data")
            ));
        }
        if paid.estimated_interest() {
            notes.push_str(&format!(
                "<p class=\"text-xs text-secondary mt-2\">{}</p>",
                t("loans.tabs.repayment_progress.estimated_interest")
            ));
        }
        let paid_so_far = t_with(
            "loans.tabs.repayment_progress.paid_so_far",
            &[(
                "date",
                &kernel::i18n::l_date(as_of, "long") as &dyn std::fmt::Display,
            )],
        );
        cards.push_str(
            &Card::new()
                .content(Html(format!(
                    "<p class=\"text-sm text-secondary mb-2\">{}</p>\
                     <dl class=\"space-y-2\">{rows}</dl>{notes}",
                    escape(&paid_so_far),
                )))
                .render()
                .0,
        );
    }

    format!("<div class=\"grid grid-cols-1 {grid} gap-4 mt-4\">{cards}</div>")
}

/// A money figure with its share of the whole in secondary text (`number_to_percentage(ratio * 100,
/// precision: 0)`).
fn amount_with_share(amount: Money, ratio: f64) -> String {
    format!(
        "{} <span class=\"text-secondary\">{}</span>",
        escape(&money_text(Some(amount))),
        percentage_of(ratio * 100.0, 0),
    )
}

/// One `dt`/`dd` row of a card, through the design system's detail row.
fn value_row(label: &str, value: &str, value_class: &str, class: Option<&str>) -> String {
    let mut row = DetailRow::new(label)
        .value_class(value_class)
        .value_slot(Html(value.to_string()));
    if let Some(class) = class {
        row = row.class(class);
    }
    row.render().0
}
