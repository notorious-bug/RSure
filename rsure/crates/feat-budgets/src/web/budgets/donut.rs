//! `budgets/_budget_donut`, `_copy_previous_prompt` and `_over_allocation_warning`: what the top-left
//! panel of the budget page shows.

use kernel::money::{FormatOptions, Money};
use rust_decimal::Decimal;
use serde::Serialize;
use ui::ds::button::Button;
use ui::ds::link::Link;
use ui::html::{Attrs, Html, escape};
use ui::i18n::{t, t_with};
use ui::icons::Icon;

use crate::budget::{Budget, DonutSegment};
use crate::budget_category::Bc;
use crate::web::{budget_categories_path, edit_budget_path};

/// `budgets/_budget_donut`: the ring of what is spent against the budget, with the figures in its
/// centre and a hidden legend entry per category for the Stimulus controller to show on hover.
pub fn budget_donut(budget: &Budget, editable: bool) -> Html {
    let param = budget.to_param();
    let edit_href = edit_budget_path(&param);
    let currency = &budget.row.currency;
    let segments = Html(segments_json(&budget.to_donut_segments()));
    let inner_center = if budget.initialized() {
        let spent_tone = tone_for(budget.available_to_spend());
        let amount = format!(
            "<div data-donut-chart-target=\"amount\" class=\"mb-2 text-3xl font-medium privacy-sensitive whitespace-nowrap {spent_tone}\">{}</div>",
            escape(&budget.money(budget.actual_spending()).format())
        );
        let of_budget = t_with(
            "budgets.budget_donut.of_budget",
            &[("amount", &budget.money(budgeted(budget)).format())],
        );
        let action = if editable {
            Link::new()
                .text(&of_budget)
                .variant("secondary")
                .icon("pencil")
                .icon_right()
                .size("sm")
                .href(&edit_href)
                .render()
                .0
        } else {
            format!(
                "<p class=\"text-secondary text-sm\">{}</p>",
                escape(&of_budget)
            )
        };
        format!(
            "<div class=\"text-secondary text-sm mb-2\"><span>{}</span></div>{amount}{action}",
            escape(&t("budgets.budget_donut.spent"))
        )
    } else {
        let amount = format!(
            "<div data-donut-chart-target=\"amount\" class=\"text-subdued text-3xl mb-2 privacy-sensitive whitespace-nowrap\"><span>{}</span></div>",
            escape(&Money::new(Decimal::ZERO, currency).format())
        );
        let action = if editable {
            Link::new()
                .text(&t("budgets.budget_donut.new_budget"))
                .size("sm")
                .icon("plus")
                .href(&edit_href)
                .render()
                .0
        } else {
            String::new()
        };
        format!("{amount}{action}")
    };

    let mut legend = String::new();
    for line in budget.donut_budget_categories() {
        legend.push_str(&legend_entry(budget, line, editable));
    }
    let unused_tone = "text-primary";
    legend.push_str(&format!(
        "<div id=\"segment_unused\" class=\"hidden\"><p class=\"text-sm text-secondary text-center mb-2\">{}</p><p data-donut-chart-target=\"amount\" class=\"text-3xl font-medium {unused_tone} privacy-sensitive whitespace-nowrap\">{}</p></div>",
        escape(&t("budgets.budget_donut.unused")),
        escape(&budget.money(budget.available_to_spend()).format())
    ));

    let attrs = Attrs::new()
        .data("controller", "donut-chart")
        .data("donut_chart_segments_value", segments.as_str())
        .set("class", "relative h-full");
    let body = format!(
        "<div data-donut-chart-target=\"chartContainer\" class=\"absolute inset-0 pointer-events-none\"></div>\
         <div data-donut-chart-target=\"contentContainer\" class=\"flex justify-center items-center h-full\">\
         <div data-donut-chart-target=\"defaultContent\" class=\"flex flex-col items-center\">{inner_center}</div>\
         {legend}</div>"
    );
    Html(format!("<div{attrs}>{body}</div>"))
}

/// `budget.budgeted_spending`, nil counted as zero.
fn budgeted(budget: &Budget) -> Decimal {
    budget.row.budgeted_spending.unwrap_or_default()
}

/// `available_to_spend.negative? ? "text-destructive" : "text-primary"`.
fn tone_for(available: Decimal) -> &'static str {
    if available < Decimal::ZERO {
        "text-destructive"
    } else {
        "text-primary"
    }
}

/// One category's hidden legend entry: its name, what it spent and its budget.
fn legend_entry(budget: &Budget, line: Bc<'_>, editable: bool) -> String {
    let id = line.id;
    let tone = tone_for(line.available_to_spend());
    let color = escape(&line.category().color);
    let of_budget = t_with(
        "budgets.budget_donut.of_budget",
        &[(
            "amount",
            &line
                .money(line.bc.budgeted_spending)
                .format_with(&FormatOptions {
                    precision: Some(0),
                    ..FormatOptions::default()
                }),
        )],
    );
    let action = if editable {
        Link::new()
            .text(&of_budget)
            .variant("secondary")
            .icon("pencil")
            .icon_right()
            .size("sm")
            .href(&budget_categories_path(&budget.to_param()))
            .render()
            .0
    } else {
        format!(
            "<p class=\"text-secondary text-sm\">{}</p>",
            escape(&of_budget)
        )
    };
    format!(
        "<div id=\"segment_{id}\" class=\"hidden\"><div class=\"flex flex-col gap-2 items-center\">\
         <div class=\"flex items-center gap-3\"><div class=\"w-1 h-3 rounded-xl\" style=\"background-color: {color}\"></div>\
         <p class=\"text-sm text-secondary\">{}</p></div>\
         <p data-donut-chart-target=\"amount\" class=\"text-3xl font-medium privacy-sensitive whitespace-nowrap {tone}\">{}</p>\
         {action}</div></div>",
        escape(&line.category().display_name()),
        escape(&line.money(line.actual_spending()).format())
    )
}

/// `to_donut_segments_json` as Rails serialises it: an array of `{color, amount, id}` objects, the
/// amount a string.
fn segments_json(segments: &[DonutSegment]) -> String {
    #[derive(Serialize)]
    struct Segment<'a> {
        color: &'a str,
        amount: String,
        id: &'a str,
    }
    let json: Vec<Segment<'_>> = segments
        .iter()
        .map(|segment| Segment {
            color: &segment.color,
            amount: segment.amount.to_string(),
            id: &segment.id,
        })
        .collect();
    serde_json::to_string(&json).expect("segments serialise")
}

/// `budgets/_copy_previous_prompt`: offers to copy the last set-up month's budget.
pub fn copy_previous_prompt(budget: &Budget, source_name: &str) -> Html {
    let param = budget.to_param();
    let copy = Button::new()
        .text(&t_with(
            "budgets.copy_previous_prompt.copy_button",
            &[("source_name", &source_name)],
        ))
        .href(&format!("/budgets/{param}/copy_previous"))
        .method("post")
        .icon("copy")
        .render();
    let fresh = Link::new()
        .text(&t("budgets.copy_previous_prompt.fresh_button"))
        .variant("secondary")
        .icon("plus")
        .href(&edit_budget_path(&param))
        .render();
    Html(format!(
        "<div class=\"flex flex-col gap-4 items-center justify-center h-full\">{}\
         <div class=\"text-center\"><p class=\"text-primary font-medium\">{}</p>\
         <p class=\"text-secondary text-sm mt-1\">{}</p></div>\
         <div class=\"flex flex-col sm:flex-row items-center gap-2\">{}{}</div></div>",
        Icon::new("copy").size("lg").render().0,
        escape(&t("budgets.copy_previous_prompt.title")),
        escape(&t_with(
            "budgets.copy_previous_prompt.description",
            &[("source_name", &source_name)],
        )),
        copy.0,
        fresh.0
    ))
}

/// `budgets/_over_allocation_warning`: the budget is allocated beyond what it holds.
pub fn over_allocation_warning(budget: &Budget, editable: bool) -> Html {
    let fix = if editable {
        Link::new()
            .text(&t("budgets.over_allocation_warning.fix_allocations"))
            .variant("secondary")
            .size("sm")
            .icon("pencil")
            .icon_right()
            .href(&budget_categories_path(&budget.to_param()))
            .render()
            .0
    } else {
        String::new()
    };
    Html(format!(
        "<div class=\"flex flex-col gap-4 items-center justify-center h-full\">{}\
         <p class=\"text-secondary text-sm text-center\">{}</p>{fix}</div>",
        Icon::new("alert-triangle")
            .size("lg")
            .color("destructive")
            .render()
            .0,
        escape(&t("budgets.over_allocation_warning.over_allocated_message"))
    ))
}
