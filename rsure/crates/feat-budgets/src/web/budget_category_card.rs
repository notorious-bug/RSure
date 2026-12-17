//! `budget_categories/_budget_category`: one line of a budget as a card linking to the line's page.
//! The budget page and the categories page both render it.

use kernel::money::{FormatOptions, Money};
use rust_decimal::Decimal;
use ui::ds::pill::Pill;
use ui::ds::simple::FilledIcon;
use ui::html::{Attrs, Html, escape, link_to};
use ui::i18n::{t, t_with};
use ui::icons::Icon;
use uuid::Uuid;

use crate::budget_category::{Bc, CategoryInfo};

/// `budget_budget_category_path(budget, budget_category)`.
pub fn budget_category_path(month_year: &str, id: Uuid) -> String {
    format!("/budgets/{month_year}/budget_categories/{id}")
}

/// The card for an initialized budget's line, or for an uninitialized one without the monthly
/// average (use [`budget_category_card_with`] to show it).
pub fn budget_category_card(bc: Bc<'_>, show_budget_meta: bool) -> Html {
    budget_category_card_with(bc, show_budget_meta, None)
}

/// The card; `median` is the line's `category_median_monthly_expense`, which only the uninitialized
/// card shows. It is read from the database, so the caller loads it before rendering.
pub fn budget_category_card_with(
    bc: Bc<'_>,
    show_budget_meta: bool,
    median: Option<Decimal>,
) -> Html {
    let name = bc.category().display_name();
    let href = budget_category_path(&bc.budget.to_param(), bc.id);
    let body = if bc.initialized() {
        initialized_body(&bc, show_budget_meta, &name)
    } else {
        uninitialized_body(&bc, median, &name)
    };
    let link = link_to(
        &href,
        &Attrs::new()
            .set("class", "group block w-full px-4 py-2 bg-container")
            .data("turbo_frame", "drawer"),
        &Html(body),
    );
    Html(format!(
        "<turbo-frame id=\"budget_category_{}\" class=\"flex-1 min-w-0 block\">{}</turbo-frame>",
        bc.id, link.0
    ))
}

fn initialized_body(bc: &Bc<'_>, show_budget_meta: bool, name: &str) -> String {
    let category = bc.category();
    let color = escape(&category.color);
    let over = bc.over_budget();
    let near = bc.near_limit();
    let (tone, label_key, pill_icon) = if over {
        (
            "error",
            "reports.budget_performance.status.over",
            "alert-circle",
        )
    } else if near {
        (
            "warning",
            "reports.budget_performance.status.warning",
            "alert-triangle",
        )
    } else {
        (
            "success",
            "reports.budget_performance.status.good",
            "check-circle",
        )
    };
    let pill = Pill::new()
        .label(&t(label_key))
        .tone(tone)
        .marker(false)
        .icon(pill_icon)
        .render();
    let bar_color = if over {
        "bg-destructive"
    } else if near {
        "bg-warning"
    } else {
        "bg-success"
    };

    let mut out = format!(
        "<div class=\"flex items-center lg:justify-between gap-2 mb-3\">\
         <div class=\"h-9 w-9 flex-shrink-0 group-hover:scale-105 transition-all duration-300 rounded-full flex justify-center items-center\" \
         style=\"background-color: color-mix(in oklab, {color} 10%, transparent); border-color: color-mix(in oklab, {color} 10%, transparent); color: {color};\">{}</div>\
         <h3 class=\"flex-1 min-w-0 font-medium text-primary truncate\">{}</h3>\
         <div class=\"flex items-center gap-3 flex-shrink-0 ml-auto\">{}</div>\
         </div>",
        category_icon(category, "md", "current"),
        escape(name),
        pill.0
    );
    out.push_str(&format!(
        "<div class=\"mb-3\"><div class=\"h-1.5 bg-container-inset rounded-full overflow-hidden\">\
         <div class=\"h-full {bar_color} rounded-full transition-all duration-500\" style=\"inline-size: {:?}%\"></div>\
         </div></div>",
        bc.bar_width_percent()
    ));

    let mut details = String::new();
    details.push_str(&format!(
        "<div class=\"whitespace-nowrap w-full sm:w-auto\"><span class=\"text-sm text-secondary\">{}:</span> <span class=\"font-medium text-primary privacy-sensitive\">{}</span></div>",
        escape(&t("reports.budget_performance.spent")),
        money_text(&bc.money(bc.actual_spending()))
    ));
    if show_budget_meta {
        let shared = if bc.inherits_parent_budget() {
            format!(
                "<span class=\"inline-flex items-center rounded-full px-2 py-0.5 text-xs font-medium bg-gray-tint-5 text-secondary\">{}</span>",
                escape(&t("reports.budget_performance.shared"))
            )
        } else {
            String::new()
        };
        details.push_str(&format!(
            "<div class=\"whitespace-nowrap w-full sm:w-auto inline-flex items-center gap-1\"><span class=\"text-sm text-secondary\">{}:</span> <span class=\"font-medium text-primary privacy-sensitive\">{}</span>{shared}</div>",
            escape(&t("reports.budget_performance.budgeted")),
            money_text(&bc.money(bc.bc.budgeted_spending))
        ));
        if bc.rolled_over() {
            let amount = bc.money(bc.display_rolled_over_amount());
            details.push_str(&format!(
                "<div class=\"whitespace-nowrap w-full sm:w-auto text-xs text-secondary privacy-sensitive\">{}</div>",
                escape(&t_with(
                    "budget_categories.budget_category.rolled_over",
                    &[("amount", &money_text(&amount))],
                ))
            ));
        }
        if let Some((daily, days)) = bc.suggested_daily_spending() {
            details.push_str(&format!(
                "<div class=\"w-full sm:w-auto text-xs text-subdued\">{}</div>",
                escape(&t_with(
                    "reports.budget_performance.suggested_daily",
                    &[("amount", &daily.format()), ("days", &days)],
                ))
            ));
        }
        // Bills reservations are metadata like the budgeted figure above, so compact callers that
        // opt out of the meta row stay compact.
        let reserved = bc.bills_reserved();
        if reserved.amount() > Decimal::ZERO {
            details.push_str(&format!(
                "<div class=\"whitespace-nowrap text-xs text-secondary\">{}</div>",
                escape(&t_with(
                    "budget_categories.bills_reserved",
                    &[("amount", &money_text(&reserved))],
                ))
            ));
        }
        let unconvertible = bc.bills_reserved_unconvertible_count();
        if unconvertible > 0 {
            details.push_str(&format!(
                "<div class=\"whitespace-nowrap text-xs text-warning\">{}</div>",
                escape(&t_with(
                    "budget_categories.bills_reserved_unconvertible",
                    &[("count", &unconvertible)],
                ))
            ));
        }
    }
    let remaining = if bc.available_to_spend() >= Decimal::ZERO {
        let tone = if near {
            "text-yellow-500"
        } else {
            "text-green-500"
        };
        format!(
            "<span class=\"text-sm text-secondary\">{}:</span> <span class=\"font-medium {tone} privacy-sensitive\">{}</span>",
            escape(&t("reports.budget_performance.remaining")),
            money_text(&bc.money(bc.available_to_spend()))
        )
    } else {
        format!(
            "<span class=\"text-sm text-secondary\">{}:</span> <span class=\"font-medium text-red-500 privacy-sensitive\">{}</span>",
            escape(&t("reports.budget_performance.over_by")),
            money_text(&bc.money(bc.available_to_spend().abs()))
        )
    };
    details.push_str(&format!(
        "<div class=\"whitespace-nowrap w-full sm:w-auto lg:ml-auto\">{remaining}</div>"
    ));
    out.push_str(&format!(
        "<div class=\"flex flex-wrap items-center gap-x-4 gap-y-2 text-sm\">{details}</div>"
    ));
    out
}

fn uninitialized_body(bc: &Bc<'_>, median: Option<Decimal>, name: &str) -> String {
    let category = bc.category();
    let color = escape(&category.color);
    let average = match median {
        Some(median) => format!(
            "<p class=\"text-sm text-secondary font-medium privacy-sensitive\">{}</p>",
            escape(&t_with(
                "budget_categories.budget_category_form.monthly_average",
                &[(
                    "amount",
                    &bc.money(median).format_with(&FormatOptions {
                        precision: Some(0),
                        ..FormatOptions::default()
                    }),
                )],
            ))
        ),
        None => String::new(),
    };
    format!(
        "<div class=\"flex items-center gap-3\">\
         <div class=\"w-8 h-8 flex-shrink-0 group-hover:scale-105 transition-all duration-300 rounded-full flex justify-center items-center\" style=\"color: {color}\">{}</div>\
         <div class=\"min-w-0 flex-1\"><p class=\"text-sm font-medium text-primary truncate\">{}</p>{average}</div>\
         <div class=\"ml-auto text-right flex-shrink-0\"><p class=\"text-sm font-medium text-primary whitespace-nowrap privacy-sensitive\">{}</p></div>\
         </div>",
        category_icon(category, "sm", "current"),
        escape(name),
        money_text(&bc.money(bc.actual_spending()))
    )
}

/// The category's icon, or its initials on a filled circle when it has no Lucide icon.
fn category_icon(category: &CategoryInfo, size: &str, color: &str) -> String {
    if category.lucide_icon.is_empty() {
        FilledIcon::new()
            .variant("text")
            .hex_color(&category.color)
            .text(&category.display_name())
            .size(size)
            .rounded()
            .render()
            .0
    } else {
        Icon::new(&category.lucide_icon).color(color).render().0
    }
}

/// `format_money(money)`: the money's own format, escaped as ERB escapes it.
fn money_text(money: &Money) -> String {
    escape(&money.format())
}
