//! `budgets/_budget_tabs`, `_budget_categories`, `_category_section` and `_category_group`: the
//! category lists of the budget page, split into over-budget and on-track.

use std::collections::HashMap;

use rust_decimal::Decimal;
use ui::ds::controls::{Segment, SegmentedControl};
use ui::html::{Html, escape};
use ui::i18n::t;
use ui::icons::icon;
use ui::shared::ruler;
use uuid::Uuid;

use crate::budget::Budget;
use crate::budget_category::{Bc, Group};
use crate::helper::{self, ViewState};
use crate::web::budgets::budget_category_card::budget_category_card_with;

/// `category_median_monthly_expense` of each line, keyed by the line id. Only the uninitialized
/// budget's cards show it, so an initialized budget loads none.
pub type Medians = HashMap<Uuid, Decimal>;

/// Loads the medians an uninitialized budget's cards show; empty for an initialized budget.
pub async fn load_medians(budget: &Budget) -> sqlx::Result<Medians> {
    let mut medians = Medians::new();
    if budget.initialized() {
        return Ok(medians);
    }
    for line in budget.category_views().chain([budget.uncategorized_view()]) {
        let median = budget
            .category_median_monthly_expense(line.category_id)
            .await?;
        medians.insert(line.id, median);
    }
    Ok(medians)
}

/// `budgets/_budget_tabs`: the All, Over Budget and On Track filter.
pub fn budget_tabs(params_filter: Option<&str>) -> Html {
    let current_filter = params_filter
        .filter(|filter| matches!(*filter, "all" | "over_budget" | "on_track"))
        .unwrap_or("all");
    let segment = |label_key: &str, value: &str| {
        let mut segment = Segment::new(&t(label_key))
            .data("action", "click->budget-filter#setFilter")
            .data("budget_filter_filter_param", value)
            .data("budget_filter_target", "tab");
        if current_filter == value {
            segment = segment.active();
        }
        segment
    };
    let control = SegmentedControl::new()
        .full_width()
        .aria_label(&t("budgets.show.filter.aria_label"))
        .class("w-full lg:w-auto")
        .segment(segment("budgets.show.filter.all", "all"))
        .segment(segment("budgets.show.filter.over_budget", "over_budget"))
        .segment(segment("budgets.show.filter.on_track", "on_track"));
    Html(format!(
        "<div class=\"w-full flex justify-center\"><div class=\"max-w-full w-full lg:w-auto overflow-x-auto no-scrollbar\">{}</div></div>",
        control.render().0
    ))
}

/// `budgets/_budget_categories`.
pub fn budget_categories(budget: &Budget, medians: &Medians) -> Html {
    let state: ViewState<'_> = helper::budget_categories_view_state(budget);
    let mut out = String::from("<div class=\"space-y-4\">");
    if state.over_budget_count > 0 {
        out.push_str(&category_section(
            budget,
            state.over_budget_count,
            &state.over_budget_groups,
            state.uncategorized_budget_category,
            state.show_over_budget_uncategorized,
            true,
            medians,
        ));
    }
    out.push_str(&category_section(
        budget,
        state.on_track_count,
        &state.on_track_groups,
        state.uncategorized_budget_category,
        state.show_on_track_uncategorized,
        false,
        medians,
    ));
    out.push_str("</div>");
    Html(out)
}

/// `budgets/_category_section`.
fn category_section(
    budget: &Budget,
    count: usize,
    groups: &[Group<'_>],
    uncategorized: Bc<'_>,
    show_uncategorized: bool,
    over_budget_mode: bool,
    medians: &Medians,
) -> String {
    let (target, title) = if over_budget_mode {
        (
            "overBudget",
            t("budgets.show.over_budget_categories.short_title"),
        )
    } else {
        ("onTrack", t("budgets.show.on_track_categories.short_title"))
    };
    let mut body = String::new();
    for (index, group) in groups.iter().enumerate() {
        if index > 0 {
            body.push_str(&ruler(None).0);
        }
        let parent_visible = if over_budget_mode {
            group.budget_category.any_over_budget()
        } else if budget.initialized() {
            group.budget_category.visible_on_track()
        } else {
            true
        };
        body.push_str(&category_group(
            group,
            parent_visible,
            over_budget_mode,
            medians,
        ));
    }
    if show_uncategorized {
        if !groups.is_empty() {
            body.push_str(&ruler(None).0);
        }
        let show_meta = if over_budget_mode {
            uncategorized.over_budget_with_budget()
        } else {
            true
        };
        body.push_str(&format!(
            "<div class=\"py-2\">{}</div>",
            card(uncategorized, show_meta, medians).0
        ));
    }
    format!(
        "<div class=\"bg-container-inset rounded-xl p-1\" data-budget-filter-target=\"{target}\">\
         <div class=\"flex items-center gap-1.5 px-4 py-2 text-xs font-medium text-secondary uppercase\">\
         <p>{}</p>\
         <span class=\"text-subdued\">&middot;</span>\
         <p>{count}</p>\
         <p class=\"ml-auto\">{}</p>\
         </div>\
         <div class=\"bg-container py-1 shadow-border-xs rounded-md\">{body}</div>\
         </div>",
        escape(&title),
        escape(&t("budgets.show.categories.amount")),
    )
}

/// `budgets/_category_group`: a top-level line and its subcategories, indented under it.
fn category_group(
    group: &Group<'_>,
    parent_visible: bool,
    over_budget_mode: bool,
    medians: &Medians,
) -> String {
    let mut out = String::new();
    if parent_visible {
        let show_meta = !over_budget_mode || group.budget_category.over_budget_with_budget();
        out.push_str(&format!(
            "<div class=\"py-2\">{}</div>",
            card(group.budget_category, show_meta, medians).0
        ));
    }
    for subcategory in &group.budget_subcategories {
        let show_meta = !over_budget_mode || subcategory.over_budget_with_budget();
        if parent_visible {
            out.push_str(&format!(
                "<div class=\"py-2 w-full flex items-start\">\
                 <div class=\"ml-8 pt-4 flex items-center justify-center text-subdued\">{}</div>{}</div>",
                icon("corner-down-right").0,
                card(*subcategory, show_meta, medians).0
            ));
        } else {
            out.push_str(&format!(
                "<div class=\"py-2\">{}</div>",
                card(*subcategory, show_meta, medians).0
            ));
        }
    }
    out
}

fn card(line: Bc<'_>, show_meta: bool, medians: &Medians) -> Html {
    budget_category_card_with(line, show_meta, medians.get(&line.id).copied())
}
