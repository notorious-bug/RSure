//! Sure's `budget_categories/` views: the wizard page (`index`), the category drawer (`show`) and
//! the partials they render (`_allocation_progress`, `_budget_category_form`,
//! `_uncategorized_budget_category_form`, `_confirm_button`, `_move_dialog`, `_no_categories`,
//! `_budget_category_donut`).
//!
//! Everything here is synchronous: the handlers load what needs the database first ([`Stats`] and
//! the drawer's recent transactions), so these functions only format.

use std::collections::HashMap;

use chrono::NaiveDate;
use kernel::i18n::{l_date, t, t_with};
use kernel::money::{Currency, FormatOptions, Money};
use rust_decimal::{Decimal, RoundingStrategy};
use ui::context;
use ui::ds::button::Button;
use ui::ds::controls::Toggle;
use ui::ds::disclosure::Disclosure;
use ui::ds::link::Link;
use ui::ds::overlays::{Dialog, DialogHeader};
use ui::helpers::hex_with_alpha;
use ui::html::{Attrs, Html, escape, to_query};
use ui::icons::{icon, icon_sized};
use uuid::Uuid;

use crate::budget::Budget;
use crate::budget_category::{Bc, Group};
use crate::web::budget_path;

/// The class list of every amount input in the allocation forms.
const FIELD_CLASS: &str = "form-field__input text-right [appearance:textfield] [&::-webkit-outer-spin-button]:appearance-none [&::-webkit-inner-spin-button]:appearance-none";

/// What a line's category averaged and typically spent per month, read once per render.
/// `None` keys the synthetic Uncategorized line.
#[derive(Debug, Default)]
pub struct Stats {
    figures: HashMap<Option<Uuid>, (Decimal, Decimal)>,
}

impl Stats {
    /// `category_avg_monthly_expense` and `category_median_monthly_expense` of every line.
    pub async fn load(budget: &Budget) -> sqlx::Result<Stats> {
        let mut keys: Vec<Option<Uuid>> =
            budget.category_views().map(|bc| bc.category_id).collect();
        keys.push(None);
        let mut figures = HashMap::new();
        for key in keys {
            let average = budget.category_avg_monthly_expense(key).await?;
            let median = budget.category_median_monthly_expense(key).await?;
            figures.insert(key, (average, median));
        }
        Ok(Stats { figures })
    }

    fn average(&self, key: Option<Uuid>) -> Decimal {
        self.figures
            .get(&key)
            .map_or(Decimal::ZERO, |figure| figure.0)
    }

    fn median(&self, key: Option<Uuid>) -> Decimal {
        self.figures
            .get(&key)
            .map_or(Decimal::ZERO, |figure| figure.1)
    }
}

/// One of the drawer's recent transactions: the entry's name, date and amount.
#[derive(Debug, Clone, PartialEq)]
pub struct RecentTransaction {
    pub name: String,
    pub date: NaiveDate,
    pub amount: Decimal,
    pub currency: String,
}

/// `dom_id(record, prefix)` for a record of class `model`.
fn dom_id(prefix: &str, model: &str, id: impl std::fmt::Display) -> String {
    format!("{prefix}_{model}_{id}")
}

/// `dom_id(budget_category, :form)`: the id a line's form is replaced by.
pub fn form_dom_id(id: Uuid) -> String {
    dom_id("form", "budget_category", id)
}

fn budget_category_url(budget: &Budget, id: Uuid) -> String {
    format!("/budgets/{}/budget_categories/{id}", budget.to_param())
}

fn move_url(budget: &Budget) -> String {
    format!("/budgets/{}/budget_categories/move", budget.to_param())
}

/// `format_money(money)`: the amount in its currency, in the current locale.
fn money(amount: Decimal, currency: &str) -> String {
    Money::new(amount, currency).format()
}

/// `money.format(precision: 0)`.
fn money_whole(amount: Decimal, currency: &str) -> String {
    Money::new(amount, currency).format_with(&FormatOptions {
        precision: Some(0),
        ..Default::default()
    })
}

/// The symbol and the input step of a currency (`Money::Currency.new(code)`).
fn symbol_and_step(code: &str) -> (String, String) {
    match Currency::find(code) {
        Some(currency) => (currency.symbol.clone(), currency.step().to_string()),
        None => (code.to_string(), "0.01".to_string()),
    }
}

/// Rails' `number_to_percentage(value, precision:)` in the English format, halves rounded away
/// from zero.
pub fn number_to_percentage(value: f64, precision: u32) -> String {
    let rounded = Decimal::from_f64_retain(value)
        .unwrap_or_default()
        .round_dp_with_strategy(precision, RoundingStrategy::MidpointAwayFromZero);
    format!("{}%", rounded.normalize())
}

/// `form_with`'s wrapper: the form tag, the method override and the CSRF token.
fn form_open(url: &str, method: &str, attrs: &Attrs) -> String {
    let mut out = format!(
        "<form{attrs} action=\"{}\" accept-charset=\"UTF-8\" method=\"post\">",
        escape(url)
    );
    if method != "post" {
        out.push_str(&format!(
            "<input type=\"hidden\" name=\"_method\" value=\"{method}\" autocomplete=\"off\" />"
        ));
    }
    if let Some(token) = context::csrf_token() {
        out.push_str(&format!(
            "<input type=\"hidden\" name=\"authenticity_token\" value=\"{}\" autocomplete=\"off\" />",
            escape(&token)
        ));
    }
    out
}

/// `budget_categories/_allocation_progress`: how much of the budget the lines have allocated.
pub fn allocation_progress(budget: &Budget) -> Html {
    let currency = budget.currency.as_str();
    let over = budget.available_to_allocate() < Decimal::ZERO;
    let dot = if over {
        "rounded-full w-1.5 h-1.5 bg-red-500"
    } else if budget.allocated_spending() > Decimal::ZERO {
        "rounded-full w-1.5 h-1.5 bg-inverse"
    } else {
        "rounded-full w-1.5 h-1.5 bg-surface-inset"
    };
    let headline = if over {
        format!(
            "<p class=\"text-primary text-sm\">{}</p>",
            escape(&t("budget_categories.allocation_progress.over_set"))
        )
    } else {
        format!(
            "<p class=\"text-secondary text-sm\">{}</p>",
            escape(&t_with(
                "budget_categories.allocation_progress.percent_set",
                &[(
                    "percent",
                    &number_to_percentage(budget.allocated_percent(), 0)
                )],
            ))
        )
    };
    let amount_class = if over { "text-red-500" } else { "text-primary" };
    let bar = if over {
        "<div class=\"absolute inset-0 bg-red-500 rounded-2xl\" style=\"width: 100%;\"></div>"
            .to_string()
    } else {
        format!(
            "<div class=\"absolute inset-0 bg-inverse rounded-2xl\" style=\"width: {}%;\"></div>",
            budget.allocated_percent()
        )
    };
    let footer = if over {
        format!(
            "<p class=\"text-secondary\">{}</p>",
            t_with(
                "budget_categories.allocation_progress.budget_exceeded_html",
                &[(
                    "amount",
                    &money(budget.available_to_allocate().abs(), currency)
                )],
            )
        )
    } else {
        format!(
            "<span class=\"text-primary privacy-sensitive\">{}</span> <span class=\"text-secondary\">{}</span>",
            escape(&money(budget.available_to_allocate(), currency)),
            escape(&t("budget_categories.allocation_progress.left_to_allocate"))
        )
    };
    Html(format!(
        "<div id=\"{id}\" class=\"space-y-2 mb-6\">\
           <div class=\"flex items-center gap-2\">\
             <div class=\"{dot}\"></div>\
             {headline}\
             <p class=\"ml-auto text-sm space-x-1\">\
               <span class=\"privacy-sensitive {amount_class}\">{allocated}</span>\
               <span class=\"text-secondary\"> / </span>\
               <span class=\"text-secondary privacy-sensitive\">{budgeted}</span>\
             </p>\
           </div>\
           <div class=\"relative h-1.5 rounded-2xl bg-surface-inset\">{bar}</div>\
           <div class=\"text-sm\">{footer}</div>\
         </div>",
        id = dom_id("allocation_progress", "budget", budget.id),
        allocated = escape(&money(budget.allocated_spending(), currency)),
        budgeted = escape(&money(
            budget.budgeted_spending.unwrap_or_default(),
            currency
        )),
    ))
}

/// `_move_button`: the arrow that opens the move dialog for a line with money to give.
fn move_button(bc: Bc<'_>) -> String {
    let title = escape(&t("budget_categories.move.button_title"));
    let name = escape(&bc.category().display_name());
    format!(
        "<button type=\"button\" class=\"text-subdued hover:text-primary p-1 rounded-md focus-ring\" \
           title=\"{title}\" aria-label=\"{title}\" data-action=\"budget-move#open\" \
           data-budget-move-from-id-param=\"{id}\" data-budget-move-from-name-param=\"{name}\" \
           data-budget-move-category-id-param=\"{category}\" data-budget-move-parent-id-param=\"{parent}\" \
           data-budget-move-available-param=\"{available}\">{arrow}</button>",
        id = bc.id,
        category = bc.category_id.map(|id| id.to_string()).unwrap_or_default(),
        parent = bc
            .category()
            .parent_id
            .map(|id| id.to_string())
            .unwrap_or_default(),
        available = escape(&money(bc.budgeted_spending, &bc.currency)),
        arrow = icon_sized("arrow-left-right", "sm", "default"),
    )
}

/// `budget_categories/_budget_category_form`: one line's name, its monthly average and its amount.
pub fn budget_category_form(budget: &Budget, stats: &Stats, bc: Bc<'_>) -> Html {
    let (symbol, step) = symbol_and_step(&budget.currency);
    let category = bc.category();
    let subcategory = bc.subcategory();
    let id = bc.id;
    let spending_id = dom_id("budgeted_spending", "budget_category", id);
    let rollover_id = dom_id("rollover_enabled", "budget_category", id);
    let placeholder = if subcategory {
        t("budget_categories.budget_category_form.shared_placeholder")
    } else {
        "0".to_string()
    };
    let title = if subcategory {
        format!(
            " title=\"{}\"",
            escape(&t("budget_categories.budget_category_form.shared_title"))
        )
    } else {
        String::new()
    };
    let toggle = Toggle::new(&rollover_id)
        .name("budget_category[rollover_enabled]")
        .checked(bc.rollover_enabled)
        .data("auto_submit_form_target", "auto")
        .render();
    let form_attrs = Attrs::new().set("data-controller", "auto-submit-form preserve-focus");
    let monthly = t_with(
        "budget_categories.budget_category_form.monthly_average",
        &[(
            "amount",
            &money_whole(stats.median(bc.category_id), &bc.currency),
        )],
    );
    let move_html = if bc.budgeted_spending > Decimal::ZERO {
        move_button(bc)
    } else {
        String::new()
    };
    let form = format!(
        "{open}\
           <div class=\"flex items-center gap-3\">\
             <div class=\"flex items-center gap-1.5\" title=\"{rollover_title}\">\
               <label for=\"{rollover_id}\" class=\"text-xs text-secondary cursor-pointer\">{rollover_label}</label>\
               {toggle}\
             </div>\
             <div class=\"form-field w-[120px]\">\
               <div class=\"flex items-center privacy-sensitive privacy-sensitive-interactive\">\
                 <span class=\"text-secondary text-sm mr-2\">{symbol}</span>\
                 <input type=\"number\" name=\"budget_category[budgeted_spending]\" id=\"{spending_id}\" \
                   class=\"{field}\" placeholder=\"{placeholder}\" step=\"{step}\" min=\"0\" \
                   value=\"{value}\" data-auto-submit-form-target=\"auto\"{title} />\
               </div>\
             </div>\
           </div>\
         </form>",
        open = form_open(&budget_category_url(budget, id), "patch", &form_attrs),
        rollover_title = escape(&t("budget_categories.budget_category_form.rollover_title")),
        rollover_label = escape(&t("budget_categories.budget_category_form.rollover_label")),
        symbol = escape(&symbol),
        field = escape(FIELD_CLASS),
        placeholder = escape(&placeholder),
        value = bc.budgeted_spending,
    );
    Html(format!(
        "<div id=\"{form_id}\" class=\"w-full flex gap-3\">\
           <div class=\"w-1 h-3 rounded-xl mt-1\" style=\"background-color: {color}\"></div>\
           <div class=\"text-sm mr-3\">\
             <p class=\"text-primary font-medium mb-0.5\">{name}</p>\
             <p class=\"text-secondary privacy-sensitive\">{monthly}</p>\
           </div>\
           <div class=\"ml-auto flex items-center gap-1.5\">{move_html}{form}</div>\
         </div>",
        form_id = form_dom_id(id),
        color = escape(&category.color),
        name = escape(&category.display_name()),
        monthly = escape(&monthly),
    ))
}

/// `_uncategorized_budget_category_form`: what is left to allocate, shown read-only.
pub fn uncategorized_budget_category_form(budget: &Budget, stats: &Stats) -> Html {
    let line = budget.uncategorized_view();
    let (symbol, _) = symbol_and_step(&budget.currency);
    let category = line.category();
    let monthly = t_with(
        "budget_categories.budget_category_form.monthly_average",
        &[("amount", &money_whole(stats.average(None), &line.currency))],
    );
    Html(format!(
        "<div id=\"{id}\" class=\"flex gap-3\">\
           <div class=\"w-1 h-3 rounded-xl mt-1\" style=\"background-color: {color}\"></div>\
           <div class=\"text-sm mr-3\">\
             <p class=\"text-primary font-medium mb-0.5\">{name}</p>\
             <p class=\"text-secondary privacy-sensitive\">{monthly}</p>\
           </div>\
           <div class=\"ml-auto\">\
             <div class=\"form-field w-[120px]\">\
               <div class=\"flex items-center privacy-sensitive\">\
                 <span class=\"text-subdued text-sm mr-2\">{symbol}</span>\
                 <input type=\"text\" name=\"uncategorized\" id=\"uncategorized\" value=\"{value}\" \
                   autocomplete=\"off\" class=\"{field}\" disabled=\"disabled\" />\
               </div>\
             </div>\
           </div>\
         </div>",
        id = dom_id("uncategorized_budget_category_form", "budget", budget.id),
        color = escape(&category.color),
        name = escape(&category.display_name()),
        monthly = escape(&monthly),
        symbol = escape(&symbol),
        value = line.budgeted_spending,
        field = escape(FIELD_CLASS),
    ))
}

/// `_confirm_button`: the link back to the budget, enabled once everything is allocated.
pub fn confirm_button(budget: &Budget) -> Html {
    let disabled = !budget.initialized() || budget.available_to_allocate() < Decimal::ZERO;
    let mut button = Button::new()
        .text(&t("budget_categories.confirm_button.confirm"))
        .variant("primary")
        .full_width()
        .href(&budget_path(&budget.to_param()))
        .method("get");
    if disabled {
        button = button.flag("disabled");
    }
    let button = button.render();
    Html(format!(
        "<div id=\"{}\">{}</div>",
        dom_id("confirm_button", "budget", budget.id),
        button.0
    ))
}

/// `_move_dialog`: the one dialog every line's move button fills in.
pub fn move_dialog(budget: &Budget, lines: &[Bc<'_>]) -> Html {
    let (_, step) = symbol_and_step(&budget.currency);
    let cancel = Button::new()
        .text(&t("budget_categories.move.cancel"))
        .variant("secondary")
        .attr("type", "button")
        .data("action", "budget-move#close")
        .render();
    let submit = Button::new()
        .text(&t("budget_categories.move.submit"))
        .attr("type", "submit")
        .data("budget_move_target", "submit")
        .render();
    let options: String = lines
        .iter()
        .map(|bc| {
            let category = bc.category();
            format!(
                "<option data-category-id=\"{category_id}\" data-parent-id=\"{parent_id}\" value=\"{id}\">{name}</option>",
                category_id = bc.category_id.map(|id| id.to_string()).unwrap_or_default(),
                parent_id = category.parent_id.map(|id| id.to_string()).unwrap_or_default(),
                id = bc.id,
                name = escape(&category.display_name()),
            )
        })
        .collect();
    let form = format!(
        "{open}\
           <input type=\"hidden\" name=\"from_id\" id=\"from_id\" data-budget-move-target=\"fromId\" autocomplete=\"off\" />\
           <p class=\"text-sm text-secondary\">\
             <span class=\"text-primary font-medium\" data-budget-move-target=\"fromName\"></span>\
             ·\
             <span class=\"tabular-nums privacy-sensitive\" data-budget-move-target=\"available\"></span>\
           </p>\
           <div class=\"space-y-1\">\
             <label for=\"budget_category_move_amount\" class=\"text-sm text-secondary\">{amount_label}</label>\
             <input type=\"number\" name=\"budget_category_move[amount]\" id=\"budget_category_move_amount\" \
               step=\"{step}\" min=\"{step}\" required=\"required\" autocomplete=\"off\" \
               class=\"form-field__input w-full text-right tabular-nums privacy-sensitive\" \
               data-budget-move-target=\"amount\" />\
           </div>\
           <div class=\"space-y-1\">\
             <label for=\"to_id\" class=\"text-sm text-secondary\">{to_label}</label>\
             <select name=\"to_id\" id=\"to_id\" class=\"form-field__input w-full\" data-budget-move-target=\"toSelect\">{options}</select>\
           </div>\
           <p class=\"hidden text-sm text-secondary\" data-budget-move-target=\"noDestination\">{no_destination}</p>\
           <div class=\"flex justify-end gap-2 pt-1\">{cancel}{submit}</div>\
         </form>",
        open = form_open(
            &move_url(budget),
            "post",
            &Attrs::new()
                .set("class", "space-y-4")
                .set("data-action", "turbo:submit-end->budget-move#submitEnd"),
        ),
        amount_label = escape(&t("budget_categories.move.amount_label")),
        to_label = escape(&t("budget_categories.move.to_label")),
        no_destination = escape(&t("budget_categories.move.no_destination")),
        cancel = cancel.0,
        submit = submit.0,
    );
    let body = Html(format!("<div class=\"px-0\">{form}</div>"));
    Dialog::new()
        .auto_open(false)
        .disable_frame()
        .width("sm")
        .data("budget_move_target", "dialog")
        .header(DialogHeader::new().title(&t("budget_categories.move.dialog_title")))
        .body(body)
        .render()
}

/// `_no_categories`: what the wizard shows instead of the lines when the family has none.
pub fn no_categories(categories_locked: bool, guest: bool) -> Html {
    let actions = if categories_locked || guest {
        String::new()
    } else {
        let bootstrap = Button::new()
            .text(&t("budget_categories.no_categories.use_defaults"))
            .href("/categories/bootstrap")
            .render();
        let new_category = Link::new()
            .text(&t("budget_categories.no_categories.new_category"))
            .variant("outline")
            .icon("plus")
            .href("/categories/new")
            .frame("modal")
            .render();
        format!(
            "<div class=\"flex items-center gap-2\">{}{}</div>",
            bootstrap.0, new_category.0
        )
    };
    Html(format!(
        "<div class=\"flex justify-center items-center\">\
           <div class=\"text-center flex flex-col items-center max-w-[500px]\">\
             <h2 class=\"text-lg text-primary font-medium\">{oops}</h2>\
             <p class=\"text-secondary text-sm max-w-sm mx-auto mb-4\">{message}</p>\
             {actions}\
           </div>\
         </div>",
        oops = escape(&t("budget_categories.no_categories.oops")),
        message = escape(&t("budget_categories.no_categories.no_categories_message")),
    ))
}

/// `to_donut_segments_json` as the donut's Stimulus controller reads it. A line with no spending
/// draws one unused segment whose amount is the number 1; the others carry their amounts as JSON
/// strings, as Rails serialises BigDecimal.
fn donut_segments_json(bc: Bc<'_>) -> String {
    if bc.actual_spending() <= Decimal::ZERO {
        return "[{\"color\":\"var(--budget-unallocated-fill)\",\"amount\":1,\"id\":\"unused\"}]"
            .to_string();
    }
    let items: Vec<String> = bc
        .to_donut_segments()
        .iter()
        .map(|segment| {
            format!(
                "{{\"color\":{},\"amount\":\"{}\",\"id\":{}}}",
                serde_json::to_string(&segment.color).unwrap_or_default(),
                segment.amount,
                serde_json::to_string(&segment.id).unwrap_or_default(),
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

/// `_budget_category_donut`: the category's colour ring and its icon or initial.
pub fn budget_category_donut(bc: Bc<'_>) -> Html {
    let category = bc.category();
    let inner = if category.lucide_icon.is_empty() {
        let initial: String = category
            .display_name()
            .chars()
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default();
        format!(
            "<span class=\"text-sm uppercase\" style=\"color: {}\">{}</span>",
            escape(&category.color),
            escape(&initial)
        )
    } else {
        format!(
            "<span style=\"color: {}\">{}</span>",
            escape(&category.color),
            icon_sized(&category.lucide_icon, "sm", "current").0
        )
    };
    Html(format!(
        "<div class=\"relative h-full\" data-controller=\"donut-chart\" \
           data-donut-chart-segments-value=\"{segments}\" \
           data-donut-chart-segment-height-value=\"5\" data-donut-chart-segment-opacity-value=\"0.2\">\
           <div data-donut-chart-target=\"chartContainer\" class=\"absolute inset-0 pointer-events-none\"></div>\
           <div data-donut-chart-target=\"contentContainer\" class=\"flex justify-center items-center h-full p-1\">\
             <div data-donut-chart-target=\"defaultContent\" class=\"h-full w-full rounded-full flex flex-col items-center justify-center\" \
               style=\"background-color: {tint}\">{inner}</div>\
           </div>\
         </div>",
        segments = escape(&donut_segments_json(bc)),
        tint = hex_with_alpha(&category.color, 0.05),
    ))
}

/// `_uncategorized`-less index body: the wizard's content (`budget_categories/index`).
pub fn index_body(
    budget: &Budget,
    stats: &Stats,
    has_categories: bool,
    categories_locked: bool,
    guest: bool,
) -> Html {
    let title = escape(&t("budget_categories.index.title"));
    let description = escape(&t("budget_categories.index.description"));
    let lines: Vec<Bc<'_>> = budget.category_views().collect();
    let content = if !has_categories {
        format!(
            "<div class=\"bg-container shadow-border-xs rounded-lg p-4\">{}</div>",
            no_categories(categories_locked, guest).0
        )
    } else {
        let mut groups = String::new();
        for group in Group::for_categories(&lines) {
            groups.push_str("<div class=\"space-y-4\">");
            groups.push_str(&budget_category_form(budget, stats, group.budget_category).0);
            groups.push_str("<div class=\"space-y-4\">");
            for sub in &group.budget_subcategories {
                groups.push_str(&format!(
                    "<div class=\"w-full flex items-center gap-4\">\
                       <div class=\"ml-4 flex items-center justify-center text-subdued\">{}</div>{}\
                     </div>",
                    icon("corner-down-right").0,
                    budget_category_form(budget, stats, *sub).0
                ));
            }
            groups.push_str("</div></div>");
        }
        format!(
            "<div class=\"max-w-md mx-auto\" data-controller=\"budget-move\">{progress}\
               <div class=\"space-y-4 mb-4\">{groups}{uncategorized}</div>\
               {confirm}{dialog}\
             </div>",
            progress = allocation_progress(budget).0,
            uncategorized = uncategorized_budget_category_form(budget, stats).0,
            confirm = confirm_button(budget).0,
            dialog = move_dialog(budget, &lines).0,
        )
    };
    Html(format!(
        "<div><div class=\"space-y-6\">\
           <div class=\"text-center space-y-2\">\
             <h1 class=\"text-3xl text-primary font-medium\">{title}</h1>\
             <p class=\"text-secondary text-sm max-w-md mx-auto\">{description}</p>\
           </div>\
           <div class=\"mx-auto max-w-lg\">{content}</div>\
         </div></div>"
    ))
}

/// The drawer's header, body and sections (`budget_categories/show`). `recent` holds the line's
/// newest transactions, already filtered and ordered.
pub fn show_body(
    budget: &Budget,
    line: Bc<'_>,
    stats: &Stats,
    recent: &[RecentTransaction],
) -> Html {
    let currency = line.currency.as_str();
    let initialized = budget.initialized();
    let category = line.category();
    let actual = line.actual_spending();

    let mut header = format!(
        "<div><p class=\"text-sm text-secondary\">{category_label}</p>\
           <h3 class=\"text-2xl font-medium text-primary\">{name}</h3>",
        category_label = escape(&t("budget_categories.show.category")),
        name = escape(&category.display_name()),
    );
    if initialized {
        header.push_str(&format!(
            "<p class=\"text-sm text-secondary\">\
               <span class=\"text-primary privacy-sensitive\">{actual}</span>\
               <span>/</span>\
               <span class=\"privacy-sensitive\">{budgeted}</span>\
             </p>",
            actual = escape(&money(actual, currency)),
            budgeted = escape(&money(line.budgeted_spending, currency)),
        ));
    }
    header.push_str("</div>");
    if initialized {
        header.push_str(&format!(
            "<div class=\"ml-auto w-10 h-10\">{}</div>",
            budget_category_donut(line).0
        ));
    }

    let mut overview = String::from("<div class=\"pb-4\"><dl class=\"space-y-3 px-3 py-2\">");
    overview.push_str(&row(
        &t_with(
            "budget_categories.show.spending",
            &[("date", &l_date(budget.start_date, "%b %Y"))],
        ),
        &format!(
            "<dd class=\"text-primary font-medium privacy-sensitive\">{}</dd>",
            escape(&money(actual, currency))
        ),
    ));
    if initialized {
        let available = line.available_to_spend();
        let status_value = if available < Decimal::ZERO {
            format!(
                "<dd class=\"flex items-center gap-1 text-red-500 font-medium privacy-sensitive\">{icon}{amount}<span>{text}</span></dd>",
                icon = icon_sized("alert-circle", "sm", "destructive").0,
                amount = escape(&money(available.abs(), currency)),
                text = escape(&t("budget_categories.show.overspent")),
            )
        } else if available.is_zero() {
            format!(
                "<dd class=\"flex items-center gap-1 text-orange-500 font-medium privacy-sensitive\">{icon}{amount}<span>{text}</span></dd>",
                icon = icon_sized("x-circle", "sm", "warning").0,
                amount = escape(&money(available, currency)),
                text = escape(&t("budget_categories.show.left")),
            )
        } else {
            format!(
                "<dd class=\"text-primary flex items-center gap-1 text-green-500 font-medium privacy-sensitive\">{icon}{amount}<span>{text}</span></dd>",
                icon = icon_sized("check-circle", "sm", "success").0,
                amount = escape(&money(available, currency)),
                text = escape(&t("budget_categories.show.left")),
            )
        };
        overview.push_str(&row(&t("budget_categories.show.status"), &status_value));
        overview.push_str(&row(
            &t("budget_categories.show.budgeted"),
            &format!(
                "<dd class=\"text-primary font-medium privacy-sensitive\">{}</dd>",
                escape(&money(line.budgeted_spending, currency))
            ),
        ));
        if line.rolled_over() {
            overview.push_str(&row(
                &t("budget_categories.show.rolled_over"),
                &format!(
                    "<dd class=\"text-primary font-medium privacy-sensitive\">{}</dd>",
                    escape(&money(line.display_rolled_over_amount(), currency))
                ),
            ));
        }
    }
    overview.push_str(&row(
        &t("budget_categories.show.monthly_average_spending"),
        &format!(
            "<dd class=\"text-primary font-medium privacy-sensitive\">{}</dd>",
            escape(&money(stats.average(line.category_id), currency))
        ),
    ));
    overview.push_str(&row(
        &t("budget_categories.show.monthly_median_spending"),
        &format!(
            "<dd class=\"text-primary font-medium privacy-sensitive\">{}</dd>",
            escape(&money(stats.median(line.category_id), currency))
        ),
    ));
    overview.push_str("</dl></div>");

    let recent_html = recent_section(&line, recent);

    let body = format!(
        "<div class=\"space-y-4\">{}{}</div>",
        Disclosure::new()
            .title(&t("budget_categories.show.overview"))
            .align("right")
            .open(true)
            .content(Html(overview))
            .render()
            .0,
        Disclosure::new()
            .title(&t("budget_categories.show.recent_transactions"))
            .align("right")
            .open(true)
            .content(Html(recent_html))
            .render()
            .0,
    );
    Dialog::new()
        .variant("drawer")
        .header(DialogHeader::new().content(Html(header)))
        .body(Html(body))
        .render()
}

/// One `dl` row of the drawer's overview.
fn row(label: &str, value: &str) -> String {
    format!(
        "<div class=\"flex items-center justify-between text-sm\"><dt class=\"text-secondary\">{}</dt>{value}</div>",
        escape(label)
    )
}

/// The drawer's recent transactions with their link to the transactions list.
fn recent_section(line: &Bc<'_>, recent: &[RecentTransaction]) -> String {
    let mut out = String::from("<div class=\"space-y-2\"><div class=\"px-3 py-4 space-y-2\">");
    if recent.is_empty() {
        out.push_str(&format!(
            "<p class=\"text-secondary text-sm mb-4\">{}</p>",
            escape(&t("budget_categories.show.no_transactions"))
        ));
    } else {
        out.push_str("<ul class=\"space-y-2 mb-4\">");
        for (index, transaction) in recent.iter().enumerate() {
            let connector = if index == recent.len() - 1 {
                String::new()
            } else {
                "<div class=\"h-12 w-px bg-alpha-black-200\"></div>".to_string()
            };
            out.push_str(&format!(
                "<li class=\"flex gap-4 text-sm space-y-1\">\
                   <div class=\"flex flex-col items-center gap-1.5 pt-2\">\
                     <div class=\"rounded-full h-1.5 w-1.5 bg-gray-300\"></div>{connector}\
                   </div>\
                   <div class=\"flex justify-between w-full\">\
                     <div>\
                       <p class=\"text-secondary text-xs uppercase\">{date}</p>\
                       <a class=\"text-primary hover:underline\" data-turbo-frame=\"_top\" href=\"/transactions\">{name}</a>\
                     </div>\
                     <p class=\"text-primary font-medium privacy-sensitive\">{amount}</p>\
                   </div>\
                 </li>",
                date = escape(&l_date(transaction.date, "short")),
                name = escape(&transaction.name),
                amount = escape(&money(transaction.amount, &transaction.currency)),
            ));
        }
        out.push_str("</ul>");
        let query = to_query(&[
            ("q[budget_id]".to_string(), line.budget.row.id.to_string()),
            (
                "q[categories][]".to_string(),
                line.category().filter_value(),
            ),
            (
                "q[end_date]".to_string(),
                line.budget.row.end_date.to_string(),
            ),
            (
                "q[start_date]".to_string(),
                line.budget.row.start_date.to_string(),
            ),
        ]);
        let href = format!("/transactions?{query}");
        out.push_str(
            &Link::new()
                .text(&t("budget_categories.show.view_all_transactions"))
                .variant("outline")
                .full_width()
                .href(&href)
                .frame("_top")
                .render()
                .0,
        );
    }
    out.push_str("</div></div>");
    out
}
