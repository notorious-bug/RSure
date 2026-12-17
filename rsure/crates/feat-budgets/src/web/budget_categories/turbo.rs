//! The Turbo Stream bodies of `budget_categories/update.turbo_stream.erb` and
//! `move.turbo_stream.erb`: which page regions each allocation change re-renders.

use kernel::auth::flash::Flash;
use ui::html::Html;
use ui::layouts::parts;

use super::views::{
    Stats, allocation_progress, budget_category_form, confirm_button, form_dom_id,
    uncategorized_budget_category_form,
};
use crate::budget::Budget;
use crate::budget_category::Bc;

/// `turbo_stream.replace(target)` with the content in a `template`.
fn replace(target: &str, content: &Html) -> String {
    format!(
        "<turbo-stream action=\"replace\" target=\"{target}\"><template>{}</template></turbo-stream>",
        content.0
    )
}

/// `turbo_stream.append(target)` with the content in a `template`.
fn append(target: &str, content: &Html) -> String {
    format!(
        "<turbo-stream action=\"append\" target=\"{target}\"><template>{}</template></turbo-stream>",
        content.0
    )
}

/// `flash_notification_stream_items`: each flash message appended to the notification tray.
pub fn flash_items(flash: &Flash) -> String {
    let mut out = String::new();
    if let Some(message) = &flash.notice {
        out.push_str(&append("notification-tray", &parts::notice(message, None)));
    }
    if let Some(message) = &flash.alert {
        out.push_str(&append("notification-tray", &parts::alert(message)));
    }
    out
}

/// The budget-wide regions: the allocation progress, the uncategorized line and the confirm button.
fn budget_regions(budget: &Budget, stats: &Stats) -> String {
    format!(
        "{}{}{}",
        replace(
            &format!("allocation_progress_budget_{}", budget.id),
            &allocation_progress(budget)
        ),
        replace(
            &format!("uncategorized_budget_category_form_budget_{}", budget.id),
            &uncategorized_budget_category_form(budget, stats)
        ),
        replace(
            &format!("confirm_button_budget_{}", budget.id),
            &confirm_button(budget)
        ),
    )
}

/// The forms a line's allocation drags along: a subcategory pulls its parent and its siblings, a
/// parent pushes down to its children.
fn related_forms(budget: &Budget, stats: &Stats, line: Bc<'_>) -> String {
    let mut out = String::new();
    if line.subcategory() {
        if let Some(parent) = line.parent_budget_category() {
            out.push_str(&replace(
                &form_dom_id(parent.id),
                &budget_category_form(budget, stats, parent),
            ));
        }
        for sibling in line.siblings() {
            out.push_str(&replace(
                &form_dom_id(sibling.id),
                &budget_category_form(budget, stats, sibling),
            ));
        }
    } else {
        for subcategory in line.subcategories() {
            out.push_str(&replace(
                &form_dom_id(subcategory.id),
                &budget_category_form(budget, stats, subcategory),
            ));
        }
    }
    out
}

/// `update.turbo_stream.erb`: the budget regions, then the forms related to the updated line.
pub fn update_stream(budget: &Budget, stats: &Stats, line: Bc<'_>) -> String {
    let mut out = budget_regions(budget, stats);
    out.push_str(&related_forms(budget, stats, line));
    out
}

/// `move.turbo_stream.erb`: the flash, the budget regions, then both ends of the move with their
/// related forms.
pub fn move_stream(
    budget: &Budget,
    stats: &Stats,
    flash: &Flash,
    from: Bc<'_>,
    to: Bc<'_>,
) -> String {
    let mut out = flash_items(flash);
    out.push_str(&budget_regions(budget, stats));
    for line in [from, to] {
        out.push_str(&replace(
            &form_dom_id(line.id),
            &budget_category_form(budget, stats, line),
        ));
        out.push_str(&related_forms(budget, stats, line));
    }
    out
}
