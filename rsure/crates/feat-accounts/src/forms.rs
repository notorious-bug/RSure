//! The account form (Sure's `accounts/_form`): one body shared by the simple types' new and edit
//! pages. A type adds its own fields here; only the depository's subtype is so far.

use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::models::AccountableType;
use ui::ds::alert::Alert;
use ui::forms::{Field, FormBuilder};
use ui::html::{Attrs, Html, escape};
use ui::i18n::{t, t_with};
use ui::layouts::{Layout, Page};
use uuid::Uuid;

use crate::accountable::humanized_class_name;
use crate::credit_card_form::{self, CardFormValues};
use crate::sidebar::snake_case;

/// What the form shows: the submitted values, or a stored account's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FormValues {
    /// The `return_to` the page was opened with, carried by the form's hidden field.
    pub return_to: String,
    pub name: String,
    pub balance: String,
    pub opening_balance_date: String,
    pub subtype: String,
    pub institution_name: String,
    pub institution_domain: String,
    pub notes: String,
    pub exclude_from_reports: bool,
    /// A property's own fields; empty for the other types.
    pub year_built: String,
    pub area_value: String,
    pub area_unit: String,
    /// A vehicle's own fields and purchase; empty for the other types.
    pub make: String,
    pub model: String,
    pub year: String,
    pub mileage_value: String,
    pub mileage_unit: String,
    pub purchase_price: String,
    pub purchase_price_shown: String,
    pub purchase_date: String,
    /// An investment's own fields: its grouped subtype options and cost basis method. Set by the
    /// investments crate, which owns the subtype table; `None` for every other type.
    pub investment: Option<InvestmentFormFields>,
    /// A loan's own fields, rendered by the loans crate (its subtype, terms and rate-change rows).
    /// The form places them where Sure's `accounts/_form` yields, after the opening balance; `None`
    /// for every other type.
    pub loan_section: Option<Html>,
    /// A credit card's own fields; `None` for every other type.
    pub card: Option<CardFormValues>,
}

/// What an investment's form shows beyond the shared fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InvestmentFormFields {
    /// `Investment.subtypes_grouped_for_select`: each region's label and its `(label, key)`
    /// options, in the order the form shows them.
    pub subtype_groups: Vec<(String, Vec<(String, &'static str)>)>,
    /// The cost basis method shown on the edit of an account that supports trades (Sure's
    /// `account.persisted? && account.supports_trades?`). `None` hides the select.
    pub cost_basis_method: Option<String>,
}

/// A property's address, as Sure's `address` form shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AddressValues {
    pub line1: String,
    pub line2: String,
    pub locality: String,
    pub region: String,
    pub country: String,
    pub postal_code: String,
    pub county: String,
}

/// Sure's `Depository::SUBTYPES`, in its order.
pub const DEPOSITORY_SUBTYPES: &[&str] =
    &["cash", "checking", "savings", "hsa", "cd", "money_market"];

/// Sure's `Property::SUBTYPES`, in its order.
pub const PROPERTY_SUBTYPES: &[&str] = &[
    "single_family_home",
    "multi_family_home",
    "condominium",
    "townhouse",
    "investment_property",
    "second_home",
    "apartment",
    "plot",
    "commercial",
    "agri_land",
];

/// The area units a property's area is measured in, as Sure's overview form submits them. Sure's
/// model defaults to `sqft`.
pub const AREA_UNITS: &[&str] = &["sqft", "sqm"];

/// The subtype select a type's form shows: its subtypes, the select's label key and the prefix of
/// its option labels. Types without subtypes show none.
fn subtype_options(
    kind: AccountableType,
) -> Option<(&'static [&'static str], &'static str, &'static str)> {
    match kind {
        // Sure labels the depository select with the model's attribute name, "Account type".
        AccountableType::Depository => Some((
            DEPOSITORY_SUBTYPES,
            "activerecord.attributes.depository.subtype",
            "accounts.form.subtypes",
        )),
        AccountableType::Property => Some((
            PROPERTY_SUBTYPES,
            "accounts.form.property_type_label",
            "accounts.form.property_subtypes",
        )),
        _ => None,
    }
}

/// A select over `keys` under `builder`, each option labelled `<prefix>.<key>`.
fn select(builder: &FormBuilder, name: &str, prefix: &str, keys: &[&str], field: &Field) -> Html {
    let labels: Vec<String> = keys
        .iter()
        .map(|key| t(&format!("{prefix}.{key}")))
        .collect();
    let choices: Vec<(&str, &str)> = labels
        .iter()
        .map(String::as_str)
        .zip(keys.iter().copied())
        .collect();
    builder.select(name, &choices, field)
}

/// Sure's investment subtype select (`investments/_form`): the subtypes in option groups by region.
/// The prompt shows while no subtype is chosen; the blank "None" option always does.
fn investment_subtype_select(
    builder: &FormBuilder,
    investment: &InvestmentFormFields,
    selected: &str,
) -> Html {
    let mut options = String::new();
    if selected.is_empty() {
        options.push_str(&format!(
            "<option value=\"\">{}</option>",
            escape(&t("investments.form.subtype_prompt"))
        ));
    }
    options.push_str(&format!(
        "<option value=\"\">{}</option>",
        escape(&t("investments.form.none"))
    ));
    for (label, choices) in &investment.subtype_groups {
        options.push_str(&format!("<optgroup label=\"{}\">", escape(label)));
        for (text, key) in choices {
            let mark = if *key == selected { " selected" } else { "" };
            options.push_str(&format!(
                "<option value=\"{}\"{mark}>{}</option>",
                escape(key),
                escape(text)
            ));
        }
        options.push_str("</optgroup>");
    }
    let field = Field::new().label(&t("activerecord.attributes.investment.subtype"));
    // The shared builder writes the select's tag and label; the options are added inside it. Rails
    // derives the id from the nested name with its brackets turned into underscores.
    let html = builder.select("subtype", &[], &field).0;
    let html = html.replace(
        "account[accountable_attributes]_subtype",
        "account_accountable_attributes_subtype",
    );
    Html::raw(html.replacen("</select>", &format!("{options}</select>"), 1))
}

/// Sure's cost basis method select, with its hint (`accounts/_form`).
fn cost_basis_select(builder: &FormBuilder, method: &str) -> Html {
    let field = Field::new()
        .label(&t("accounts.form.cost_basis_method_label"))
        .selected(method);
    let select_html = select(
        builder,
        "cost_basis_method",
        "accounts.form.cost_basis_methods",
        &["average", "fifo"],
        &field,
    );
    Html::raw(format!(
        "<div class=\"space-y-1\">{}<p class=\"text-secondary text-sm\">{}</p></div>",
        select_html.0,
        escape(&t("accounts.form.cost_basis_method_hint"))
    ))
}

/// A property's screens (Sure's `properties/_form_tabs`): the overview, address and value
/// tabs above `form`, with the open one marked. `open` is `overview`, `address` or `value`.
pub fn with_property_tabs(id: Uuid, open: &str, form: Html) -> Html {
    let tabs = [
        ("overview", "accounts.form.tabs.overview", "edit"),
        ("address", "accounts.form.tabs.address", "address"),
        ("value", "accounts.form.tabs.value", "balances"),
    ];
    let mut links = String::new();
    for (key, label, path) in tabs {
        let (current, style) = if key == open {
            (
                " aria-current=\"page\"",
                "border-primary text-primary font-medium",
            )
        } else {
            ("", "border-transparent text-secondary")
        };
        links.push_str(&format!(
            "<a href=\"/properties/{id}/{path}\"{current} class=\"border-b-2 px-3 py-2 text-sm {style}\">{}</a>",
            t(label)
        ));
    }
    Html::raw(format!(
        "<nav aria-label=\"{}\" class=\"flex gap-2 border-b border-primary\">{links}</nav>{}",
        t("accounts.form.tabs.aria_label"),
        form.0
    ))
}

/// The account type's name, as a flash and a page title show it.
pub fn type_label(kind: AccountableType) -> String {
    t(&format!("accounts.types.{}", snake_case(kind.as_str())))
}

/// A page title with the account type's label in it, such as "New Cash".
pub fn type_message(key: &str, kind: AccountableType) -> String {
    let label = type_label(kind);
    let arg: &dyn std::fmt::Display = &label;
    t_with(key, &[("type", arg)])
}

/// A flash notice with the type's class name in it, such as "Depository account created". Sure's
/// `accountable_resource` passes `accountable_type.name.underscore.humanize`, not the label.
pub fn notice_message(key: &str, kind: AccountableType) -> String {
    let name = humanized_class_name(kind);
    let arg: &dyn std::fmt::Display = &name;
    t_with(key, &[("type", arg)])
}

/// The message a form shows above its fields, as Sure's `properties/_form_alert`: the notice of a
/// saved update, or the error of a refused one.
#[derive(Debug, Clone, Copy)]
pub enum FormMessage<'a> {
    Notice(&'a str),
    Error(&'a str),
}

/// The alert of `message` for a form body; empty without a message.
fn message_alert(message: Option<FormMessage<'_>>) -> String {
    match message {
        Some(FormMessage::Notice(text)) => Alert::new().variant("success").message(text).render().0,
        Some(FormMessage::Error(text)) => Alert::new().variant("error").message(text).render().0,
        None => String::new(),
    }
}

/// The form for a simple type. `creating` adds the opening-balance date and the create button.
/// `error` is the message shown above the fields when a submit was refused.
pub fn account_form(
    kind: AccountableType,
    action: &str,
    method: &str,
    values: &FormValues,
    message: Option<FormMessage<'_>>,
    creating: bool,
) -> Html {
    let fields = FormBuilder::new("account");
    let subtype_field = FormBuilder::new("account[accountable_attributes]");
    let mut attrs = Attrs::new().set("class", "flex flex-col gap-4 grow text-primary");
    // Sure's `accounts/_form`: an edit submits through Turbo and a new account posts the page. The
    // property forms always post the page.
    if creating || kind == AccountableType::Property {
        attrs = attrs.set("data-turbo", "false");
    }
    fields.form_with(action, method, &attrs, |f| {
        let mut body = String::new();
        body.push_str(&message_alert(message));
        body.push_str(
            &f.input_field("hidden", "return_to", &Field::new().value(&values.return_to))
                .0,
        );
        body.push_str(
            &f.text_field(
                "name",
                &Field::new()
                    .label(&t("accounts.form.name_label"))
                    .placeholder(&t("accounts.form.name_placeholder"))
                    .required()
                    .value(&values.name),
            )
            .0,
        );
        body.push_str(
            &f.text_field(
                "balance",
                &Field::new()
                    .label(&t("accounts.form.balance"))
                    .required()
                    .value(&values.balance),
            )
            .0,
        );
        if creating {
            body.push_str(
                &f.date_field(
                    "opening_balance_date",
                    &Field::new()
                        .label(&t("accounts.form.opening_balance_date_label"))
                        .required()
                        .value(&values.opening_balance_date),
                )
                .0,
            );
        }
        if let Some(section) = &values.loan_section {
            body.push_str(&section.0);
        }
        if let (AccountableType::CreditCard, Some(card)) = (kind, &values.card) {
            body.push_str(&credit_card_form::section(card).0);
        }
        if let Some((keys, label, prefix)) = subtype_options(kind) {
            // Sure's overview asks a property's type with a prompt and as required.
            let mut field = Field::new().label(&t(label));
            if !values.subtype.is_empty() {
                field = field.selected(&values.subtype);
            }
            if kind == AccountableType::Property {
                field = field
                    .required()
                    .prompt(&t("accounts.form.property_subtype_prompt"));
            }
            body.push_str(&select(&subtype_field, "subtype", prefix, keys, &field).0);
        }
        if let (AccountableType::Investment, Some(investment)) = (kind, &values.investment) {
            body.push_str(
                &investment_subtype_select(&subtype_field, investment, &values.subtype).0,
            );
            if let Some(method) = &investment.cost_basis_method {
                body.push_str(&cost_basis_select(&fields, method).0);
            }
        }
        if kind == AccountableType::Vehicle {
            for (name, label, value) in [
                ("make", "accounts.form.make_label", &values.make),
                ("model", "accounts.form.model_label", &values.model),
                ("year", "accounts.form.year_label", &values.year),
                ("mileage_value", "accounts.form.mileage_label", &values.mileage_value),
                ("mileage_unit", "accounts.form.mileage_unit_label", &values.mileage_unit),
            ] {
                body.push_str(
                    &subtype_field
                        .text_field(name, &Field::new().label(&t(label)).value(value))
                        .0,
                );
            }
            body.push_str(
                &subtype_field
                    .text_field(
                        "initial_balance",
                        &Field::new()
                            .label(&t("accounts.form.purchase_price_label"))
                            .value(&values.purchase_price),
                    )
                    .0,
            );
            body.push_str(
                &subtype_field
                    .date_field(
                        "purchase_date",
                        &Field::new()
                            .label(&t("accounts.form.purchase_date_label"))
                            .value(&values.purchase_date),
                    )
                    .0,
            );
            body.push_str(
                &subtype_field
                    .input_field(
                        "hidden",
                        "initial_balance_shown",
                        &Field::new().value(&values.purchase_price_shown),
                    )
                    .0,
            );
        }
        if kind == AccountableType::Property {
            body.push_str(
                &subtype_field
                    .text_field(
                        "year_built",
                        &Field::new()
                            .label(&t("accounts.form.year_built_label"))
                            .value(&values.year_built),
                    )
                    .0,
            );
            body.push_str(
                &subtype_field
                    .text_field(
                        "area_value",
                        &Field::new()
                            .label(&t("accounts.form.area_value_label"))
                            .value(&values.area_value),
                    )
                    .0,
            );
            body.push_str(
                &select(
                    &subtype_field,
                    "area_unit",
                    "accounts.form.area_units",
                    AREA_UNITS,
                    &Field::new()
                        .label(&t("accounts.form.area_unit_label"))
                        .selected(&values.area_unit),
                )
                .0,
            );
        }
        body.push_str(
            &f.text_field(
                "institution_name",
                &Field::new()
                    .label(&t("accounts.form.institution_name_label"))
                    .placeholder(&t("accounts.form.institution_name_placeholder"))
                    .value(&values.institution_name),
            )
            .0,
        );
        body.push_str(
            &f.text_field(
                "institution_domain",
                &Field::new()
                    .label(&t("accounts.form.institution_domain_label"))
                    .placeholder(&t("accounts.form.institution_domain_placeholder"))
                    .value(&values.institution_domain),
            )
            .0,
        );
        body.push_str(
            &f.textarea(
                "notes",
                &Field::new()
                    .label(&t("accounts.form.notes_label"))
                    .placeholder(&t("accounts.form.notes_placeholder"))
                    .value(&values.notes),
            )
            .0,
        );
        body.push_str(&format!(
            "<div class=\"flex items-center justify-between gap-2\"><span class=\"text-sm\">{}</span>{}</div>",
            t("accounts.form.exclude_from_reports"),
            f.toggle("exclude_from_reports", values.exclude_from_reports)
                .render()
                .0
        ));
        let submit = if creating {
            t("accounts.form.submit_create")
        } else {
            t("accounts.form.submit_update")
        };
        body.push_str(&f.submit(&submit).0);
        Html::raw(body)
    })
}

/// The page around a form: the application layout, titled with the type's name.
pub async fn form_page(
    state: &AppState,
    current: &CurrentUser,
    kind: AccountableType,
    title_key: &str,
    path: &str,
    body: Html,
) -> Html {
    let title = type_message(title_key, kind);
    titled_page(state, current, &title, path, body).await
}

/// The application layout around `body`, under `title` and the accounts breadcrumbs.
pub async fn titled_page(
    state: &AppState,
    current: &CurrentUser,
    title: &str,
    path: &str,
    body: Html,
) -> Html {
    let layout = Layout::for_request(state, current).await.path(path);
    let page = Page::new(body).title(title).breadcrumbs(&[
        ("Home", Some("/")),
        ("Accounts", Some("/accounts")),
        (title, None),
    ]);
    layout.application(&page)
}

/// What the balances screen shows: the balance (the purchase price while a property is a draft),
/// its currency and, on a draft, the purchase date.
pub struct BalanceValues {
    pub balance: String,
    pub currency: String,
    pub purchase_date: String,
}

/// The balances screen (Sure's `properties/balances`). A draft asks for the purchase price and
/// date; an active property asks for its estimated market value.
pub fn balances_form(
    action: &str,
    draft: bool,
    values: &BalanceValues,
    message: Option<FormMessage<'_>>,
) -> Html {
    let fields = FormBuilder::new("account");
    let attrs = Attrs::new().set("class", "flex flex-col gap-4 grow text-primary");
    fields.form_with(action, "patch", &attrs, |f| {
        let mut body = String::new();
        body.push_str(&message_alert(message));
        let balance_label = if draft {
            t("accounts.form.purchase_price_label")
        } else {
            t("properties.balances.market_value_label")
        };
        body.push_str(
            &f.text_field(
                "balance",
                &Field::new()
                    .label(&balance_label)
                    .required()
                    .value(&values.balance),
            )
            .0,
        );
        body.push_str(
            &f.text_field(
                "currency",
                &Field::new()
                    .label(&t("accounts.form.currency_label"))
                    .value(&values.currency),
            )
            .0,
        );
        if draft {
            body.push_str(
                &f.date_field(
                    "purchase_date",
                    &Field::new()
                        .label(&t("accounts.form.purchase_date_label"))
                        .value(&values.purchase_date),
                )
                .0,
            );
        }
        let submit = if draft {
            t("properties.balances.next")
        } else {
            t("properties.balances.save")
        };
        body.push_str(&f.submit(&submit).0);
        Html::raw(body)
    })
}

/// The address screen (Sure's `properties/address`): the address fields, under `address[...]`.
pub fn address_form(
    action: &str,
    values: &AddressValues,
    message: Option<FormMessage<'_>>,
) -> Html {
    let fields = FormBuilder::new("address");
    let attrs = Attrs::new().set("class", "flex flex-col gap-4 grow text-primary");
    fields.form_with(action, "patch", &attrs, |f| {
        let mut body = message_alert(message);
        let rows = [
            ("line1", "accounts.form.address.line1_label", &values.line1),
            ("line2", "accounts.form.address.line2_label", &values.line2),
            (
                "locality",
                "accounts.form.address.locality_label",
                &values.locality,
            ),
            (
                "region",
                "accounts.form.address.region_label",
                &values.region,
            ),
            (
                "country",
                "accounts.form.address.country_label",
                &values.country,
            ),
            (
                "postal_code",
                "accounts.form.address.postal_code_label",
                &values.postal_code,
            ),
            (
                "county",
                "accounts.form.address.county_label",
                &values.county,
            ),
        ];
        for (name, label, value) in rows {
            body.push_str(
                &f.text_field(name, &Field::new().label(&t(label)).value(value))
                    .0,
            );
        }
        body.push_str(&f.submit(&t("accounts.form.submit_update")).0);
        Html::raw(body)
    })
}
