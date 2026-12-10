//! The gap before the next paycheck (`bills/_paycheck_bridge.html.erb` when the cash covers it, and
//! `bills/_paycheck_shortfall.html.erb` when it does not). Both report the window the planner leaves
//! out of the timeline.

use chrono::NaiveDate;
use kernel::i18n::{l_date, t, t_with};
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::ds::disclosure::Disclosure;
use ui::html::{Html, escape};

use super::helper::{self, paycheck_bridge_aria, paycheck_bridge_segments};
use super::paycheck_item;
use super::paycheck_period::segment_class;
use crate::engine::paycheck_planner::Period;

/// Bills the covered bridge lists before folding the rest away.
const VISIBLE_ITEMS: usize = helper::PAYCHECK_BRIDGE_VISIBLE_ITEMS;

/// `_paycheck_bridge`: what is due before payday against the cash on hand, when the cash covers it.
pub fn render(period: &Period, currency: &str, today: NaiveDate) -> String {
    let items = period.items_due();
    let (shown, folded) = items.split_at(VISIBLE_ITEMS.min(items.len()));
    let segments = paycheck_bridge_segments(period);
    let left = period.cash_after_obligations().unwrap_or_default();
    let cash = period.cash_on_hand.unwrap_or_default();

    let bar = if segments.is_empty() {
        String::new()
    } else {
        let parts: String = segments
            .iter()
            .map(|(segment, percent)| {
                format!(
                    "<div class=\"{}\" style=\"width: {percent}%\"></div>",
                    segment_class(*segment)
                )
            })
            .collect();
        format!(
            "<div class=\"flex h-1.5 rounded-full overflow-hidden bg-surface-inset\" role=\"img\" aria-label=\"{}\">{parts}</div>",
            escape(&paycheck_bridge_aria(period, currency)),
        )
    };

    let shown_html: String = shown
        .iter()
        .map(|item| paycheck_item::render(item, currency, false, today))
        .collect();
    let folded_html = if folded.is_empty() {
        String::new()
    } else {
        let summary = Html(format!(
            "<span class=\"flex items-center gap-1 pt-1 text-xs text-secondary hover:text-primary\">{}{}</span>",
            escape(&t_with(
                "bills.paycheck.bridge_show_more",
                &[("count", &folded.len())]
            )),
            ui::ds::disclosure::disclosure_chevron().0,
        ));
        let rows: String = folded
            .iter()
            .map(|item| paycheck_item::render(item, currency, false, today))
            .collect();
        Disclosure::new()
            .variant("inline")
            .body_class(None)
            .summary_content(summary)
            .content(Html(rows))
            .render()
            .0
    };

    format!(
        "<section class=\"bg-container rounded-xl shadow-border-xs px-4 sm:px-5 py-4 space-y-3\" data-paycheck-bridge>\
           <div class=\"flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1\">\
             <p class=\"text-sm text-primary tabular-nums privacy-sensitive\">\
               <span class=\"font-medium\">{label}</span> {amount}\
             </p>\
             <p class=\"text-xs text-secondary tabular-nums privacy-sensitive shrink-0\">{left_line}</p>\
           </div>\
           <div class=\"space-y-2\">\
             <p class=\"text-xs text-secondary\">{split}</p>\
             {bar}\
           </div>\
           <div>{shown_html}{folded_html}</div>\
         </section>",
        label = escape(&t("bills.paycheck.bridge_label")),
        amount = escape(&t_with(
            "bills.paycheck.bridge_amount",
            &[("amount", &money(period.obligation_total, currency))]
        )),
        left_line = escape(&t_with(
            "bills.paycheck.bridge_left",
            &[("amount", &money(left, currency))]
        )),
        split = escape(&t_with(
            "bills.paycheck.bridge_split",
            &[
                (
                    "date",
                    &l_date(period.ends_on + chrono::Duration::days(1), "short")
                ),
                ("cash", &money(cash, currency)),
            ]
        )),
    )
}

/// `_paycheck_shortfall`: the gap before payday when the cash does not reach what is due in it.
pub fn shortfall(period: &Period, currency: &str) -> String {
    let next_payday = l_date(period.ends_on + chrono::Duration::days(1), "short");
    let cash = money(period.cash_on_hand.unwrap_or_default(), currency);
    let largest = period.largest_obligation().map(|item| {
        format!(
            "<p class=\"text-xs text-secondary\">{heading} \
               <a href=\"/bills/{series}?occurrence={occurrence}\" data-turbo-frame=\"drawer\" data-turbo-prefetch=\"false\" class=\"text-primary hover:underline\">\
                 {name} &middot; <span class=\"tabular-nums privacy-sensitive\">{remaining}</span>\
               </a>\
             </p>",
            heading = escape(&t("bills.paycheck.shortfall_largest")),
            series = item.occurrence.series.id,
            occurrence = item.occurrence.occurrence.id,
            name = escape(&item.occurrence.display_name().unwrap_or_default()),
            remaining = escape(&money(item.remaining_total, currency)),
        )
    });
    format!(
        "<div class=\"rounded-xl bg-destructive/5 px-4 py-3 space-y-1\" role=\"status\">\
           <div class=\"flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1\">\
             <p class=\"text-sm text-primary tabular-nums privacy-sensitive\">\
               <span class=\"font-medium text-destructive\">{label}</span> {amount}\
             </p>\
             <a href=\"/bills\" class=\"text-xs text-secondary hover:text-primary shrink-0\">{review}</a>\
           </div>\
           <p class=\"text-xs text-secondary\">{split}</p>\
           {largest}\
         </div>",
        label = escape(&t("bills.paycheck.shortfall_label")),
        amount = escape(&t_with(
            "bills.paycheck.shortfall_amount",
            &[("amount", &money(period.shortfall(), currency))]
        )),
        review = escape(&t("bills.paycheck.review_plan")),
        split = escape(&t_with(
            "bills.paycheck.shortfall_split",
            &[
                ("obligations", &money(period.obligation_total, currency),),
                ("date", &next_payday),
                ("cash", &cash),
            ]
        )),
        largest = largest.unwrap_or_default(),
    )
}

fn money(amount: Decimal, currency: &str) -> String {
    ui::helpers::format_money(Some(&Money::new(amount, currency))).unwrap_or_default()
}
