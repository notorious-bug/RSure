//! One period of the income plan (`bills/_paycheck_period.html.erb`): when money arrives and what is
//! left of it, the due, reserved and safe split with its allocation bar, the bills due in the window,
//! and an expandable footer for what is held for later.

use chrono::NaiveDate;
use kernel::i18n::{l_date, t, t_with};
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::ds::disclosure::Disclosure;
use ui::html::{Html, escape};

use super::helper::{
    Segment, paycheck_allocation_aria, paycheck_allocation_segments, paycheck_period_source,
};
use super::paycheck_item;
use crate::engine::paycheck_planner::Period;

/// The bar's colour per segment.
pub fn segment_class(segment: Segment) -> &'static str {
    match segment {
        Segment::Due => "bg-inverse",
        Segment::Reserved | Segment::Covered => "bg-subdued",
        Segment::Safe => "bg-success",
        Segment::Short => "bg-destructive",
        Segment::Left => "bg-success",
    }
}

/// `_paycheck_period`: one card row of the timeline. `first` and `last` place the rail's ends.
pub fn render(
    period: &Period,
    currency: &str,
    first: bool,
    last: bool,
    today: NaiveDate,
) -> String {
    let segments = paycheck_allocation_segments(period);
    let has = |key: Segment| segments.iter().any(|(segment, _)| *segment == key);
    let short = period.short();
    let safe_tone = if short {
        "text-destructive"
    } else {
        "text-primary"
    };
    let safe_amount = money(
        if short {
            period.shortfall()
        } else {
            period.remaining
        },
        currency,
    );
    let safe_label = if short {
        t("bills.paycheck.short_after_bills")
    } else {
        t("bills.paycheck.safe_after_bills")
    };
    let safe_key = if short { Segment::Short } else { Segment::Safe };
    let legend = [
        (
            Segment::Due,
            t("bills.paycheck.due_this_period"),
            money(period.due_total, currency),
            "text-secondary".to_string(),
        ),
        (
            Segment::Reserved,
            t("bills.paycheck.reserved_ahead"),
            money(period.reserved_total, currency),
            "text-secondary".to_string(),
        ),
        (
            safe_key,
            if short {
                t("bills.paycheck.short_short")
            } else {
                t("bills.paycheck.safe_short")
            },
            safe_amount.clone(),
            format!("font-medium {safe_tone}"),
        ),
    ];

    let rail_top = if first {
        ""
    } else {
        "border-t border-transparent"
    };
    let rail_bottom = if last {
        String::new()
    } else {
        "<span class=\"flex-1 w-px bg-subdued opacity-40\"></span>".to_string()
    };
    let dot = if short {
        "bg-destructive"
    } else {
        "bg-subdued"
    };

    let income_line = if period.bridge() {
        t("bills.paycheck.no_income_arriving")
    } else {
        t_with(
            "bills.paycheck.income_amount",
            &[("amount", &money(period.income, currency))],
        )
    };

    let mut legend_html = String::new();
    for (key, label, amount, figure_class) in &legend {
        let swatch = if has(*key) {
            format!(
                "<span class=\"shrink-0 size-2 mt-1 rounded-full {}\" data-paycheck-legend-swatch aria-hidden=\"true\"></span>",
                segment_class(*key)
            )
        } else {
            "<span class=\"shrink-0 size-2\" aria-hidden=\"true\"></span>".to_string()
        };
        legend_html.push_str(&format!(
            "<div class=\"min-w-0 flex flex-col justify-between\">\
               <p class=\"flex gap-1.5 text-xs text-secondary\">{swatch}<span class=\"min-w-0\">{label}</span></p>\
               <p class=\"pl-3.5 text-sm tabular-nums privacy-sensitive {figure_class}\">{amount}</p>\
             </div>",
            label = escape(label),
            amount = escape(amount),
        ));
    }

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
            "<div class=\"flex h-1.5 rounded-full overflow-hidden bg-surface-inset mt-2\" role=\"img\" aria-label=\"{}\">{parts}</div>",
            escape(&paycheck_allocation_aria(period, currency)),
        )
    };

    let due_items = period.items_due();
    let due_block = if due_items.is_empty() {
        String::new()
    } else {
        let heading = if period.bridge() {
            t_with(
                "bills.paycheck.bills_before_payday",
                &[("count", &due_items.len())],
            )
        } else {
            t_with(
                "bills.paycheck.bills_this_period",
                &[("count", &due_items.len())],
            )
        };
        let items: String = due_items
            .iter()
            .map(|item| paycheck_item::render(item, currency, false, today))
            .collect();
        format!(
            "<div><p class=\"text-xs text-secondary\">{}</p><div class=\"mt-1\">{items}</div></div>",
            escape(&heading)
        )
    };

    let reserved_items = period.items_reserved();
    let reserved_block = if reserved_items.is_empty() {
        String::new()
    } else {
        let summary = Html(format!(
            "<span class=\"flex items-center gap-1 text-xs text-secondary hover:text-primary\">{}{}</span>",
            escape(&t_with(
                "bills.paycheck.reserved_footer",
                &[("count", &reserved_items.len())]
            )),
            ui::ds::disclosure::disclosure_chevron().0,
        ));
        let items: String = reserved_items
            .iter()
            .map(|item| paycheck_item::render(item, currency, true, today))
            .collect();
        Disclosure::new()
            .variant("inline")
            .body_class(Some("mt-1"))
            .summary_content(summary)
            .content(Html(items))
            .render()
            .0
    };

    format!(
        "<section class=\"flex gap-3 px-4 sm:px-5\">\
           <div class=\"shrink-0 flex flex-col items-center py-4 {rail_top}\" aria-hidden=\"true\">\
             <span class=\"h-7 flex items-center\">\
               <span class=\"w-1.5 h-1.5 rounded-full {dot}\"></span>\
             </span>\
             {rail_bottom}\
           </div>\
           <div class=\"flex-1 min-w-0 py-4 space-y-3 {rule}\">\
             <div class=\"flex items-start justify-between gap-3\">\
               <div class=\"min-w-0\">\
                 <p class=\"text-lg font-medium text-primary truncate leading-7\">\
                   {starts}<span class=\"text-base font-normal text-secondary\">{source}</span>\
                 </p>\
                 <p class=\"text-xs text-secondary tabular-nums privacy-sensitive\">{income_line}</p>\
               </div>\
               <div class=\"text-right shrink-0\">\
                 <p class=\"text-2xl font-medium leading-8 tabular-nums privacy-sensitive {safe_tone}\">{safe_amount}</p>\
                 <p class=\"text-xs text-secondary\">{safe_label}</p>\
               </div>\
             </div>\
             <div>\
               <div class=\"grid grid-cols-3 gap-3\">{legend_html}</div>\
               {bar}\
             </div>\
             {due_block}\
             {reserved_block}\
           </div>\
         </section>",
        rule = if first { "" } else { "border-t border-subdued" },
        starts = escape(&l_date(period.starts_on, "short")),
        source = escape(&paycheck_period_source(period)),
        income_line = escape(&income_line),
        safe_amount = escape(&safe_amount),
        safe_label = escape(&safe_label),
    )
}

fn money(amount: Decimal, currency: &str) -> String {
    ui::helpers::format_money(Some(&Money::new(amount, currency))).unwrap_or_default()
}
