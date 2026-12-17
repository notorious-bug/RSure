//! `budgets/_budget_header`: previous and next month, the month's name with its picker, and Today.
//! The owner switcher is not ported: it only shows with personal budgets, which are out of scope.

use chrono::Datelike;
use ui::ds::link::Link;
use ui::ds::overlays::{Popover, Trigger};
use ui::html::{Attrs, Html, escape};
use ui::i18n::t;
use ui::icons::Icon;

use crate::budget::{Budget, date_to_param};
use crate::web::budget_path;
use crate::web::budgets::picker::picker;

/// `budgets/_budget_header`.
pub fn budget_header(budget: &Budget) -> Html {
    let previous = match budget.previous_budget_param() {
        Some(param) => {
            Link::new()
                .variant("icon")
                .icon("chevron-left")
                .href(&budget_path(&param))
                .render()
                .0
        }
        None => format!(
            "<span class=\"text-subdued\">{}</span>",
            Icon::new("chevron-left").color("current").render().0
        ),
    };
    let next = match budget.next_budget_param() {
        Some(param) => {
            Link::new()
                .variant("icon")
                .icon("chevron-right")
                .href(&budget_path(&param))
                .render()
                .0
        }
        None => format!(
            "<span class=\"text-subdued\">{}</span>",
            Icon::new("chevron-right").color("current").render().0
        ),
    };

    let trigger_content = format!(
        "<span class=\"text-primary font-medium text-lg lg:text-base\">{}</span>{}",
        escape(&budget.name()),
        Icon::new("chevron-down").render().0
    );
    let popover = Popover::new()
        .variant("button")
        .button(Trigger::Custom {
            attrs: Attrs::new().set(
                "class",
                "flex items-center gap-1 hover:bg-surface-hover cursor-pointer rounded-md p-2",
            ),
            content: Html(trigger_content),
        })
        .custom_content(picker(&budget.family, budget.row.start_date.year()))
        .render();

    let today = Link::new()
        .text(&t("budgets.budget_header.today"))
        .variant("outline")
        .href(&budget_path(&date_to_param(budget.family.today)))
        .render();

    Html(format!(
        "<div class=\"flex items-center gap-1 mb-4\"><div class=\"flex items-center gap-2\">{previous}{next}</div>{}<div class=\"ml-auto\">{}</div></div>",
        popover.0, today.0
    ))
}
