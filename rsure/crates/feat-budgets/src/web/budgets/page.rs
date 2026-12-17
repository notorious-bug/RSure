//! The bodies of `budgets/show` and `budgets/edit`, assembled from the partials of this module.

use rust_decimal::Decimal;
use ui::ds::controls::{Tabs, Toggle};
use ui::ds::link::Link;
use ui::forms::FormBuilder;
use ui::html::{Attrs, Html, escape};
use ui::i18n::t;
use ui::icons::Icon;
use ui::money_field::MoneyField;

use crate::budget::Budget;
use crate::cash::CashPanel;
use crate::helper::budget_has_over_budget;
use crate::web::budget_categories_path;
use crate::web::budget_path;
use crate::web::budgets::categories::{Medians, budget_categories, budget_tabs};
use crate::web::budgets::donut::{budget_donut, copy_previous_prompt, over_allocation_warning};
use crate::web::budgets::header::budget_header;
use crate::web::budgets::summary::{
    CategoryTotals, actuals_summary, available_cash, budgeted_summary,
};

/// What the show page reads besides the budget itself.
pub struct ShowParts<'a> {
    /// `@source_budget.name` when an earlier budget can be copied into this one.
    pub source_name: Option<String>,
    pub totals: &'a CategoryTotals,
    /// `Some` when the goals preview is on, which is when the cash panel shows.
    pub cash: Option<&'a CashPanel>,
    /// `params[:tab]`, already defaulted to `budgeted`.
    pub tab: &'a str,
    /// `params[:filter]` for the over-budget and on-track tabs.
    pub filter: Option<&'a str>,
    pub medians: &'a Medians,
}

/// `budgets/show`.
pub fn show_body(budget: &Budget, parts: &ShowParts<'_>) -> Html {
    let donut_panel = if !budget.initialized() && parts.source_name.is_some() {
        copy_previous_prompt(budget, parts.source_name.as_deref().unwrap_or_default())
    } else if budget.initialized() && budget.available_to_allocate() < Decimal::ZERO {
        over_allocation_warning(budget, true)
    } else {
        budget_donut(budget, true)
    };

    let actuals = if budget.initialized() && budget.available_to_allocate() > Decimal::ZERO {
        Tabs::new(parts.tab)
            .button("budgeted", &t("budgets.show.tabs.budgeted"))
            .button("actuals", &t("budgets.show.tabs.actual"))
            .panel("budgeted", panel(budgeted_summary(budget)))
            .panel("actuals", panel(actuals_summary(budget, parts.totals)))
            .render()
    } else {
        panel(actuals_summary(budget, parts.totals))
    };

    let cash = match parts.cash {
        Some(cash) => available_cash(budget, cash).0,
        None => String::new(),
    };

    let has_over_budget = budget_has_over_budget(budget);
    let edit_link = if budget.initialized() {
        Link::new()
            .text(&t("budgets.show.categories.edit"))
            .variant("secondary")
            .icon("settings-2")
            .href(&budget_categories_path(&budget.to_param()))
            .render()
            .0
    } else {
        String::new()
    };
    let title_end = if has_over_budget {
        format!(
            "<div class=\"hidden lg:flex flex-1 min-w-0 px-1\">{}</div>",
            budget_tabs(parts.filter).0
        )
    } else {
        String::new()
    };
    let actions_class = if has_over_budget {
        "shrink-0 flex justify-end whitespace-nowrap"
    } else {
        "ml-auto"
    };
    let mobile_tabs = if has_over_budget {
        format!(
            "<div class=\"flex lg:hidden flex-1 min-w-0 mb-4\">{}</div>",
            budget_tabs(parts.filter).0
        )
    } else {
        String::new()
    };
    let categories_attrs = if has_over_budget {
        Attrs::new()
            .set(
                "class",
                "w-full bg-container rounded-xl shadow-border-xs p-4",
            )
            .data("controller", "budget-filter")
    } else {
        Attrs::new().set(
            "class",
            "w-full bg-container rounded-xl shadow-border-xs p-4",
        )
    };
    let categories = format!(
        "<div{categories_attrs}>\
         <div class=\"flex items-center mb-4 flex-nowrap justify-between\">\
         <h2 class=\"text-lg font-medium shrink-0\">{}</h2>{title_end}\
         <div class=\"{actions_class}\">{edit_link}</div>\
         </div>{mobile_tabs}{}</div>",
        escape(&t("budgets.show.categories.title")),
        budget_categories(budget, parts.medians).0
    );

    Html(format!(
        "<div class=\"pb-6 lg:pb-12\">{}\
         <div class=\"space-y-4\">\
         <div class=\"grid grid-cols-1 md:grid-cols-2 gap-4\">\
         <div class=\"min-h-[300px] bg-container rounded-xl shadow-border-xs p-8\">{}</div>\
         {}\
         </div>\
         {cash}\
         {categories}\
         </div></div>",
        budget_header(budget).0,
        donut_panel.0,
        actuals.0
    ))
}

fn panel(content: Html) -> Html {
    Html(format!(
        "<div class=\"bg-container rounded-xl shadow-border-xs\">{}</div>",
        content.0
    ))
}

/// `budgets/edit`: the setup form for the budget's two amounts.
pub fn edit_body(budget: &Budget, estimated_income: Decimal, estimated_spending: Decimal) -> Html {
    let url = budget_path(&budget.to_param());
    let attrs = Attrs::new()
        .set("class", "space-y-3")
        .data("controller", "budget-form");
    let form = FormBuilder::new("budget").form_with(&url, "patch", &attrs, |form| {
        let mut fields = String::new();
        fields.push_str(
            &amount_field(
                form,
                "budgeted_spending",
                &t("budgets.edit.budgeted_spending"),
                budget.row.budgeted_spending,
            )
            .0,
        );
        fields.push_str(
            &amount_field(
                form,
                "expected_income",
                &t("budgets.edit.expected_income"),
                budget.row.expected_income,
            )
            .0,
        );
        fields.push_str(&autosuggest(estimated_income, estimated_spending).0);
        fields.push_str(&form.submit(&t("budgets.edit.continue")).0);
        Html(fields)
    });

    Html(format!(
        "<div><div class=\"space-y-4\">\
         <div class=\"text-center space-y-2\">\
         <h1 class=\"text-3xl text-primary font-medium\">{}</h1>\
         <p class=\"text-secondary text-sm max-w-sm mx-auto\">{}</p>\
         </div>\
         <div class=\"mx-auto max-w-lg\">{}</div>\
         </div></div>",
        escape(&t("budgets.edit.setup_title")),
        escape(&t("budgets.edit.setup_description")),
        form.0
    ))
}

fn amount_field(form: &FormBuilder, method: &str, label: &str, value: Option<Decimal>) -> Html {
    let mut field = MoneyField::new(form, method)
        .label(label)
        .required()
        .disable_currency();
    if let Some(value) = value {
        field = field.value_decimal(value);
    }
    field.render()
}

/// The suggestion from the family's median income and spending, with the toggle that fills the
/// two fields.
fn autosuggest(income: Decimal, spending: Decimal) -> Html {
    let toggle = Toggle::new("auto_fill")
        .data("action", "change->budget-form#toggleAutoFill")
        .data("budget_form_income_param_key", "budget_expected_income")
        .data("budget_form_income_param_value", format!("{income:.2}"))
        .data("budget_form_spending_param_key", "budget_budgeted_spending")
        .data("budget_form_spending_param_value", format!("{spending:.2}"))
        .render();
    Html(format!(
        "<div class=\"border border-tertiary rounded-lg p-3 flex\">{}\
         <div class=\"ml-2 space-y-1 text-sm\">\
         <h4 class=\"text-primary\">{}</h4>\
         <p class=\"text-secondary\">{}</p>\
         </div>{}</div>",
        Icon::new("sparkles").render().0,
        escape(&t("budgets.edit.autosuggest_title")),
        escape(&t("budgets.edit.autosuggest_description")),
        toggle.0
    ))
}
