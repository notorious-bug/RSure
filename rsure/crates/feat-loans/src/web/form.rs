//! The loan fields of the account form (Sure's `loans/_form` and its rate-change partials): the
//! subtype, the terms, the rate-change rows and the snapshot they were rendered from. The shared
//! account form places this section after its opening balance, where Sure's `accounts/_form`
//! yields.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use ui::ds::button::Button;
use ui::ds::disclosure::Disclosure;
use ui::forms::{Field, FormBuilder};
use ui::html::{Html, escape};
use ui::i18n::t;
use ui::money_field::MoneyField;

use crate::helpers::{
    loan_day_count_convention_options, loan_insurance_rate_type_options, loan_rate_type_options,
};
use crate::loan::{FIXED_RATE_TYPE, MAX_PERIODS, SUBTYPES};
use crate::rate_changes::RateChangeForm;

/// The nested name of a loan's own fields: `account[accountable_attributes][<field>]`.
pub const FIELD_PREFIX: &str = "account[accountable_attributes]";

/// The loan's own fields, rendered from the form's state: the loan as it stands, and its rate
/// changes as the form shows them. `today` is the bound of the origination date picker.
pub fn loan_section(form: &RateChangeForm, currency: &str, today: NaiveDate) -> Html {
    let loan = form.loan();
    let fields = FormBuilder::new(FIELD_PREFIX);

    let mut subtype_field = Field::new()
        .label(&t("activerecord.attributes.loan.subtype"))
        .prompt(&t("loans.form.subtype_prompt"))
        .include_blank_text(&t("loans.form.none"));
    if let Some(subtype) = loan.subtype.as_deref().filter(|value| !value.is_empty()) {
        subtype_field = subtype_field.selected(subtype);
    }
    let subtype_choices: Vec<(&str, &str)> = SUBTYPES
        .iter()
        .map(|(key, short, _)| (*short, *key))
        .collect();
    // Rails derives the select's id from the nested name with its brackets turned into underscores.
    let subtype = fields
        .select("subtype", &subtype_choices, &subtype_field)
        .0
        .replace(
            "account[accountable_attributes]_",
            "account_accountable_attributes_",
        );

    let rate_type_options = loan_rate_type_options(loan);
    let rate_type_choices = pairs(&rate_type_options);
    let rate_type_field = Field::new()
        .label(&t("loans.form.rate_type"))
        .selected(loan.rate_type.as_deref().unwrap_or_default())
        .data("loan-rate-changes-target", "rateType")
        .data("action", "change->loan-rate-changes#toggle");
    let rate_type = fields
        .select("rate_type", &rate_type_choices, &rate_type_field)
        .0;

    let insurance_options = loan_insurance_rate_type_options();
    let insurance_choices = pairs(&insurance_options);
    let insurance_type_field = Field::new()
        .label(&t("loans.form.insurance_rate_type"))
        .selected(loan.insurance_rate_type.as_deref().unwrap_or_default())
        .include_blank_text(&t("loans.form.none"));
    let insurance_type = fields
        .select(
            "insurance_rate_type",
            &insurance_choices,
            &insurance_type_field,
        )
        .0;

    let day_count_options = loan_day_count_convention_options();
    let day_count_choices = pairs(&day_count_options);
    let day_count_field = Field::new()
        .label(&t("loans.form.day_count_convention"))
        .selected(&loan.day_count_convention);
    let day_count = fields
        .select("day_count_convention", &day_count_choices, &day_count_field)
        .0;

    let rate_changes_disabled = !loan.is_variable_rate_type();
    let rate_section = rate_changes(form, rate_changes_disabled);

    let body = [
        money(
            &fields,
            "initial_balance",
            &t("loans.form.initial_balance"),
            currency,
            loan.initial_balance,
            true,
        ),
        number(
            &fields,
            "interest_rate",
            &t("loans.form.interest_rate"),
            &t("loans.form.interest_rate_placeholder"),
            loan.interest_rate.map(|rate| rate.to_string()),
            &[("min", "0"), ("step", "0.005")],
        ),
        rate_type,
        money(
            &fields,
            "down_payment",
            &t("loans.form.down_payment"),
            currency,
            loan.down_payment,
            false,
        ),
        fields
            .date_field(
                "start_date",
                &Field::new()
                    .label(&t("loans.form.start_date"))
                    .value(
                        loan.start_date
                            .map(|date| date.to_string())
                            .unwrap_or_default(),
                    )
                    .attr("max", today),
            )
            .0,
        hint(&t("loans.form.start_date_hint")),
        number(
            &fields,
            "term_months",
            &t("loans.form.term_months"),
            &t("loans.form.term_months_placeholder"),
            loan.term_months.map(|months| months.to_string()),
            &[("min", "1"), ("max", &MAX_PERIODS.to_string())],
        ),
        day_count,
        hint(&t("loans.form.day_count_convention_hint")),
        number(
            &fields,
            "insurance_rate",
            &t("loans.form.insurance_rate"),
            &t("loans.form.insurance_rate_placeholder"),
            loan.insurance_rate.map(|rate| rate.to_string()),
            &[("min", "0"), ("step", "0.005")],
        ),
        insurance_type,
        hint(&t("loans.form.insurance_rate_hint")),
        format!(
            "<div class=\"flex items-center justify-between gap-4\">\
               <div class=\"space-y-1\">\
                 <p class=\"text-sm\" id=\"principal_only_transfers_label\">{}</p>\
                 <p class=\"text-secondary text-sm\">{}</p>\
               </div>{}\
             </div>",
            escape(&t("loans.form.principal_only_transfers")),
            escape(&t("loans.form.principal_only_transfers_hint")),
            fields
                .toggle("principal_only_transfers", loan.principal_only_transfers)
                .render()
                .0,
        ),
        rate_section,
    ]
    .concat();

    let snapshot = fields
        .input_field(
            "hidden",
            "rate_schedule_snapshot",
            &Field::new().value(form.rate_schedule_snapshot()),
        )
        .0;

    Html::raw(format!(
        "<div>{subtype}</div>\
         <div class=\"my-4 border-t border-primary\"></div>\
         <div class=\"space-y-2\" data-controller=\"loan-rate-changes\" \
              data-loan-rate-changes-fixed-type-value=\"{FIXED_RATE_TYPE}\">\
           {snapshot}{body}\
         </div>"
    ))
}

/// The rate-change section (`loans/_form`): disabled and hidden for a fixed loan, with its rows and
/// the template the add control clones. The disabled state is server-side, so a save without
/// JavaScript leaves a fixed loan's rows alone.
fn rate_changes(form: &RateChangeForm, disabled: bool) -> String {
    let rows = form.rate_change_rows();
    let disabled_attr = if disabled { " disabled" } else { "" };
    let hidden_attr = if disabled { " hidden" } else { "" };

    let row_html: String = rows
        .iter()
        .map(|row| {
            rate_change_row(
                Some(row.effective_date.as_str()),
                Some(row.rate.as_str()),
                disabled,
            )
        })
        .collect();
    let empty_hidden = if rows.is_empty() { "" } else { " hidden" };
    let mut add_button = Button::new()
        .text(&t("loans.form.rate_change_add"))
        .icon("plus")
        .variant("ghost")
        .data("action", "loan-rate-changes#add");
    if disabled {
        add_button = add_button.flag("disabled");
    }
    let content = format!(
        "<p class=\"text-xs text-secondary\">{}</p>\
         <input type=\"hidden\" name=\"account[accountable_attributes][rate_changes][]\" value=\"\"{disabled_attr}>\
         <div data-loan-rate-changes-target=\"rows\" class=\"space-y-2\">{row_html}</div>\
         <p data-loan-rate-changes-target=\"empty\" class=\"text-xs text-subdued\"{empty_hidden}>{}</p>\
         <template data-loan-rate-changes-target=\"template\">{}</template>\
         {}",
        escape(&t("loans.form.rate_changes_hint")),
        escape(&t("loans.form.rate_changes_empty")),
        rate_change_row(None, None, false),
        add_button.render().0,
    );
    let summary = format!(
        "<span class=\"text-sm text-secondary hover:text-primary flex items-center gap-1 py-2\">{}</span>",
        escape(&t("loans.form.rate_changes"))
    );
    format!(
        "<div data-loan-rate-changes-target=\"section\"{hidden_attr}>{}</div>",
        Disclosure::new()
            .variant("inline")
            .body_class(Some("space-y-2 mt-2 pl-4 border-l border-primary"))
            .summary_content(Html::raw(summary))
            .content(Html::raw(content))
            .render()
            .0
    )
}

/// One rate-change row: its effective date, its rate and the remove control. A fixed loan's row is
/// disabled, so it is not submitted.
fn rate_change_row(effective_date: Option<&str>, rate: Option<&str>, disabled: bool) -> String {
    let date = rate_change_field(
        &t("loans.form.rate_change_effective_date"),
        "date",
        "account[accountable_attributes][rate_changes][][effective_date]",
        effective_date,
        disabled,
        "",
    );
    let rate_field = rate_change_field(
        &t("loans.form.rate_change_rate"),
        "number",
        "account[accountable_attributes][rate_changes][][rate]",
        rate,
        disabled,
        " step=\"0.005\" min=\"0\" max=\"100\"",
    );
    let mut remove_button = Button::new()
        .text(&t("loans.form.rate_change_remove"))
        .variant("ghost")
        .class("shrink-0")
        .data("action", "loan-rate-changes#remove");
    if disabled {
        remove_button = remove_button.flag("disabled");
    }
    format!(
        "<div class=\"flex items-center gap-2\" data-rate-change-row>{date}{rate_field}{}\
         </div>",
        remove_button.render().0
    )
}

/// A rate-change row's labelled input: the label wraps the input, so the two are associated without
/// an id that would repeat on every cloned row.
fn rate_change_field(
    label: &str,
    kind: &str,
    name: &str,
    value: Option<&str>,
    disabled: bool,
    extra: &str,
) -> String {
    let value_attr = value
        .map(|value| format!(" value=\"{}\"", escape(value)))
        .unwrap_or_default();
    let disabled_attr = if disabled { " disabled" } else { "" };
    format!(
        "<div class=\"form-field\"><label class=\"form-field__body\">\
           <span class=\"form-field__label\">{}</span>\
           <input type=\"{kind}\" name=\"{name}\"{value_attr} autocomplete=\"off\" class=\"form-field__input\"{disabled_attr}{extra}>\
         </label></div>",
        escape(label)
    )
}

/// A money input of the loan (`MoneyField`), its currency fixed to the account's.
fn money(
    fields: &FormBuilder,
    method: &str,
    label: &str,
    currency: &str,
    value: Option<Decimal>,
    required: bool,
) -> String {
    let mut field = MoneyField::new(fields, method)
        .name(&format!("{FIELD_PREFIX}[{method}]"))
        .label(label)
        .hide_currency()
        .currency_value(currency);
    if required {
        field = field.required();
    }
    if let Some(value) = value {
        field = field.value_decimal(value);
    }
    field.render().0
}

/// A number input with its attributes.
fn number(
    fields: &FormBuilder,
    method: &str,
    label: &str,
    placeholder: &str,
    value: Option<String>,
    attrs: &[(&str, &str)],
) -> String {
    let mut field = Field::new().label(label).placeholder(placeholder);
    if let Some(value) = value {
        field = field.value(value);
    }
    for (name, attr) in attrs {
        field = field.attr(name, attr);
    }
    fields.number_field(method, &field).0
}

/// The muted hint under a loan field.
fn hint(text: &str) -> String {
    format!("<p class=\"text-xs text-secondary\">{}</p>", escape(text))
}

/// `(label, value)` options as the builder's `(label, value)` choices.
fn pairs(options: &[(String, String)]) -> Vec<(&str, &str)> {
    options
        .iter()
        .map(|(label, value)| (label.as_str(), value.as_str()))
        .collect()
}
