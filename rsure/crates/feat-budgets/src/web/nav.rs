//! `budgets/_budget_nav`: the Setup and Categories steps in the wizard header.

use ui::html::Html;

use crate::budget::Budget;

/// `render "budgets/budget_nav", budget:`; `request_path` is `request.path`.
pub fn budget_nav(_budget: &Budget, _request_path: &str) -> Html {
    Html::default()
}
