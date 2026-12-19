//! `budgets/_actuals_summary`, `_budgeted_summary` and `_available_cash`: the figures beside the
//! donut and the cash panel below it.

use analytics::income_statement::CategoryTotal;
use feat_taxonomy::models::category::display_name;
use rust_decimal::Decimal;
use ui::ds::alert::Alert;
use ui::html::{Html, escape};
use ui::i18n::{t, t_with};

use crate::budget::Budget;
use crate::cash::CashPanel;

/// The period's net income and expense by category, as the summaries draw them: the categories
/// with money in them, largest first.
pub struct CategoryTotals {
    pub income: Vec<CategoryTotal>,
    pub expense: Vec<CategoryTotal>,
}

/// `income_category_totals` and `expense_category_totals`.
pub async fn load_category_totals(budget: &Budget) -> sqlx::Result<CategoryTotals> {
    let net = budget
        .statement
        .net_category_totals(&budget.period())
        .await?;
    Ok(CategoryTotals {
        income: largest_first(net.net_income_categories),
        expense: largest_first(net.net_expense_categories),
    })
}

fn largest_first(categories: Vec<CategoryTotal>) -> Vec<CategoryTotal> {
    let mut kept: Vec<CategoryTotal> = categories
        .into_iter()
        .filter(|total| !total.total.is_zero())
        .collect();
    kept.sort_by(|a, b| {
        b.weight
            .partial_cmp(&a.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    kept
}

/// `actuals_summary`: what came in and went out this period.
pub fn actuals_summary(budget: &Budget, totals: &CategoryTotals) -> Html {
    let income = format!(
        "<div class=\"p-4 border-b border-secondary\">{}</div>",
        summary_block(
            &t("budgets.actuals_summary.income"),
            &budget.money(budget.actual_income()).format(),
            &totals.income,
        )
    );
    let expenses = format!(
        "<div class=\"p-4\">{}</div>",
        summary_block(
            &t("budgets.actuals_summary.expenses"),
            &budget.money(budget.actual_spending()).format(),
            &totals.expense,
        )
    );
    Html(format!("<div>{income}{expenses}</div>"))
}

fn summary_block(title: &str, amount: &str, categories: &[CategoryTotal]) -> String {
    let mut out = format!(
        "<h3 class=\"text-sm text-secondary mb-2\">{}</h3>\
         <span class=\"inline-block mb-2 text-xl font-medium text-primary privacy-sensitive\">{}</span>",
        escape(title),
        escape(amount)
    );
    if !categories.is_empty() {
        let mut bar = String::new();
        let mut legend = String::new();
        for total in categories {
            let color = escape(&total.category.color);
            bar.push_str(&format!(
                "<div class=\"h-full rounded-full\" style=\"background-color: {color}; width: {:?}%\"></div>",
                total.weight
            ));
            legend.push_str(&format!(
                "<div class=\"flex items-center gap-1.5\"><div class=\"w-2.5 h-2.5 rounded-full shrink-0\" style=\"background-color: {color}\"></div><span class=\"text-secondary\">{}</span><span class=\"text-primary\">{}</span></div>",
                escape(&display_name(&total.category.name)),
                escape(&kernel::i18n::number_to_percentage(
                    rust_decimal::Decimal::from_f64_retain(total.weight).unwrap_or_default(),
                    0,
                    false,
                ))
            ));
        }
        out.push_str(&format!(
            "<div><div class=\"flex h-1.5 mb-3 gap-1\">{bar}</div><div class=\"flex flex-wrap gap-x-2.5 gap-y-1 text-xs\">{legend}</div></div>"
        ));
    }
    out
}

/// `budgeted_summary`: what is planned against expected income and against the budgeted spending.
pub fn budgeted_summary(budget: &Budget) -> Html {
    let remaining_income = budget.remaining_expected_income();
    let income_bar = if remaining_income < Decimal::ZERO {
        format!(
            "<div class=\"rounded-md h-1.5 bg-green-500\" style=\"width: {:?}%\"></div>\
             <div class=\"rounded-md h-1.5 bg-green-500\" style=\"width: {:?}%\"></div>",
            100.0 - budget.surplus_percent(),
            budget.surplus_percent()
        )
    } else {
        format!(
            "<div class=\"rounded-md h-1.5 bg-green-500\" style=\"width: {:?}%\"></div>\
             <div class=\"rounded-md h-1.5 bg-surface-inset\" style=\"width: {:?}%\"></div>",
            budget.actual_income_percent(),
            100.0 - budget.actual_income_percent()
        )
    };
    let income_remark = if remaining_income < Decimal::ZERO {
        format!(
            "<span class=\"text-green-500\">{}</span>",
            escape(&t_with(
                "budgets.budgeted_summary.over",
                &[("amount", &budget.money(remaining_income.abs()).format())],
            ))
        )
    } else {
        format!(
            "<span class=\"text-primary\">{}</span>",
            escape(&t_with(
                "budgets.budgeted_summary.left",
                &[("amount", &budget.money(remaining_income).format())],
            ))
        )
    };
    let income = format!(
        "<div class=\"p-4 border-b border-secondary\">\
         <h3 class=\"text-sm text-secondary mb-2\">{}</h3>\
         <span class=\"inline-block mb-2 text-xl font-medium text-primary privacy-sensitive\">{}</span>\
         <div><div class=\"flex h-1.5 mb-3 gap-1\">{income_bar}</div>\
         <div class=\"flex justify-between text-sm privacy-sensitive\">\
         <p class=\"text-secondary\">{}</p>\
         <p class=\"font-medium\">{income_remark}</p>\
         </div></div></div>",
        escape(&t("budgets.budgeted_summary.expected_income")),
        escape(&budget.expected_income_money().format()),
        escape(&t_with(
            "budgets.budgeted_summary.earned",
            &[("amount", &budget.money(budget.actual_income()).format())],
        )),
    );

    let available = budget.available_to_spend();
    let spending_bar = if available < Decimal::ZERO {
        format!(
            "<div class=\"rounded-md h-1.5 bg-inverse\" style=\"width: {:?}%\"></div>\
             <div class=\"rounded-md h-1.5 bg-destructive\" style=\"width: {:?}%\"></div>",
            100.0 - budget.overage_percent(),
            budget.overage_percent()
        )
    } else {
        format!(
            "<div class=\"rounded-md h-1.5 bg-inverse\" style=\"width: {:?}%\"></div>\
             <div class=\"rounded-md h-1.5 bg-surface-inset\" style=\"width: {:?}%\"></div>",
            budget.percent_of_budget_spent(),
            100.0 - budget.percent_of_budget_spent()
        )
    };
    let spending_remark = if available < Decimal::ZERO {
        format!(
            "<span class=\"text-destructive\">{}</span>",
            escape(&t_with(
                "budgets.budgeted_summary.over",
                &[("amount", &budget.money(available.abs()).format())],
            ))
        )
    } else {
        format!(
            "<span class=\"text-primary\">{}</span>",
            escape(&t_with(
                "budgets.budgeted_summary.left",
                &[("amount", &budget.money(available).format())],
            ))
        )
    };
    let spending = format!(
        "<div class=\"p-4\">\
         <h3 class=\"text-sm text-secondary mb-2\">{}</h3>\
         <span class=\"inline-block mb-2 text-xl font-medium text-primary privacy-sensitive\">{}</span>\
         <div><div class=\"flex h-1.5 mb-3 gap-1\">{spending_bar}</div>\
         <div class=\"flex justify-between text-sm privacy-sensitive\">\
         <p class=\"text-secondary\">{}</p>\
         <p class=\"font-medium\">{spending_remark}</p>\
         </div></div></div>",
        escape(&t("budgets.budgeted_summary.budgeted")),
        escape(
            &budget
                .money(budget.row.budgeted_spending.unwrap_or_default())
                .format()
        ),
        escape(&t_with(
            "budgets.budgeted_summary.spent",
            &[("amount", &budget.money(budget.actual_spending()).format())],
        )),
    );
    Html(format!("<div>{income}{spending}</div>"))
}

/// `_available_cash`: cash on hand, what goals claim and what is free. Its goals link is not
/// ported (goals are out of scope), so the header keeps only the title and subtitle.
pub fn available_cash(budget: &Budget, panel: &CashPanel) -> Html {
    let figures = format!(
        "<dl class=\"space-y-2\">\
         <div class=\"flex items-baseline justify-between gap-3\">\
         <dt class=\"text-sm text-secondary\">{}</dt>\
         <dd class=\"text-sm text-primary tabular-nums privacy-sensitive\">{}</dd>\
         </div>\
         <div class=\"flex items-baseline justify-between gap-3 border-b border-subdued pb-2\">\
         <dt class=\"text-sm text-secondary\">{}</dt>\
         <dd class=\"text-sm text-secondary tabular-nums privacy-sensitive\">\u{2212}{}</dd>\
         </div>\
         <div class=\"flex items-baseline justify-between gap-3 -mx-2 px-2 py-2 rounded-lg bg-surface-inset\">\
         <dt class=\"text-sm font-medium text-primary\">{}</dt>\
         <dd class=\"text-2xl font-medium text-primary tabular-nums privacy-sensitive\">{}</dd>\
         </div>\
         </dl>",
        escape(&t("budgets.available_cash.available")),
        escape(&budget.money(panel.available_cash).format()),
        escape(&t("budgets.available_cash.earmarked")),
        escape(&budget.money(panel.earmarked_for_goals).format()),
        escape(&t("budgets.available_cash.free")),
        escape(&budget.money(panel.free_cash).format()),
    );
    let warning = if panel.missing_cash_currencies.is_empty() {
        String::new()
    } else {
        let message = t_with(
            "budgets.available_cash.currency_warning",
            &[
                ("currencies", &to_sentence(&panel.missing_cash_currencies)),
                ("currency", &budget.row.currency),
            ],
        );
        format!(
            "<div class=\"mt-3\">{}</div>",
            Alert::new().variant("warning").message(&message).render().0
        )
    };
    Html(format!(
        "<div class=\"w-full bg-container rounded-xl shadow-border-xs p-4\">\
         <div class=\"flex items-start justify-between gap-3 mb-3\">\
         <div class=\"min-w-0\">\
         <h2 class=\"text-sm font-medium text-primary\">{}</h2>\
         <p class=\"text-xs text-secondary mt-0.5\">{}</p>\
         </div>\
         </div>\
         {figures}{warning}</div>",
        escape(&t("budgets.available_cash.heading")),
        escape(&t("budgets.available_cash.subtitle")),
    ))
}

/// `Array#to_sentence` in English: `a`, `a and b`, `a, b, and c`.
fn to_sentence(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        [init @ .., last] => format!("{}, and {last}", init.join(", ")),
    }
}
