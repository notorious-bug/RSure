//! `budgets/_budget_nav`: the Setup and Categories steps in the wizard header.

use ui::html::{Attrs, Html, content_tag, link_to};
use ui::i18n::t;
use ui::icons::icon_sized;

use crate::budget::Budget;
use crate::web::{budget_categories_path, edit_budget_path};

/// `render "budgets/budget_nav", budget:`; `request_path` is `request.path`.
pub fn budget_nav(budget: &Budget, request_path: &str) -> Html {
    let param = budget.to_param();
    let steps = [
        Step {
            name: t("budgets.budget_nav.setup"),
            path: edit_budget_path(&param),
            complete: budget.initialized(),
        },
        Step {
            name: t("budgets.budget_nav.categories"),
            path: budget_categories_path(&param),
            complete: budget.allocations_valid(),
        },
    ];
    let mut items = String::new();
    for (index, step) in steps.iter().enumerate() {
        let is_current = request_path == step.path;
        let text_class = if is_current {
            "text-primary"
        } else if step.complete {
            "text-green-600"
        } else {
            "text-secondary"
        };
        let step_class = if is_current {
            "bg-inverse text-inverse"
        } else if step.complete {
            "bg-green-600/10 border-alpha-black-25"
        } else {
            "bg-container-inset"
        };
        let number = if step.complete && !is_current {
            icon_sized("check", "sm", "default").0
        } else {
            (index + 1).to_string()
        };
        let label = format!(
            "<div class=\"flex items-center gap-2 text-sm font-medium {text_class}\"><span class=\"{step_class} w-7 h-7 rounded-full shrink-0 inline-flex items-center justify-center border border-transparent\">{number}</span><span>{}</span></div>",
            step.name
        );
        let link = link_to(
            &step.path,
            &Attrs::new().set("class", "flex items-center gap-3"),
            &Html(label),
        );
        items.push_str(&format!(
            "<li class=\"flex items-center gap-2 group\">{}<hr class=\"border border-secondary w-12 group-last:hidden\"></li>",
            link.0
        ));
    }
    content_tag(
        "ul",
        &Attrs::new().set("class", "flex items-center gap-2"),
        &Html(items),
    )
}

struct Step {
    name: String,
    path: String,
    complete: bool,
}
