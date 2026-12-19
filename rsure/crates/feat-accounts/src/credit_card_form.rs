//! The credit card's own fields on the account form (Sure's `credit_cards/_form`): the limit and
//! available credit, the minimum payment and its percentage rule, the APR with an optional intro
//! rate, the interest basis, and the statement cycle.

use rust_decimal::Decimal;
use ui::forms::{Field, FormBuilder};
use ui::helpers::localized_ordinal;
use ui::html::{Html, escape};
use ui::i18n::t;
use ui::shared::ruler;

use crate::credit_card_statement::DAY_COUNT_BASES;

/// A card's fields as the form shows them: the stored values, or the ones submitted.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CardFormValues {
    pub available_credit: String,
    pub credit_limit: String,
    pub minimum_payment: String,
    pub minimum_payment_percent: String,
    pub minimum_payment_floor: String,
    pub apr: String,
    pub intro_apr_expires_on: String,
    pub after_intro_apr: String,
    pub annual_fee: String,
    pub expiration_date: String,
    pub statement_close_day: String,
    pub due_day: String,
    pub due_days_after_close: String,
    pub day_count_convention: String,
    /// The card has an intro rate saved, so its `apr` is the intro rate. The stored date decides
    /// the label, so a re-rendered form keeps it.
    pub intro_apr_saved: bool,
}

impl CardFormValues {
    /// A stored decimal as the form shows it: no trailing zeros.
    pub fn amount(value: Option<Decimal>) -> String {
        value.map(|v| v.normalize().to_string()).unwrap_or_default()
    }
}

/// The card section of the form, under a ruler.
pub fn section(values: &CardFormValues) -> Html {
    let builder = FormBuilder::new("account[accountable_attributes]");
    let number = |name: &str,
                  label: &str,
                  placeholder: &str,
                  value: &str,
                  min: Option<&str>,
                  max: Option<&str>,
                  step: &str| {
        let mut field = Field::new()
            .label(&t(label))
            .placeholder(placeholder)
            .value(value)
            .attr("step", step);
        if let Some(min) = min {
            field = field.attr("min", min);
        }
        if let Some(max) = max {
            field = field.attr("max", max);
        }
        builder.number_field(name, &field).0
    };
    let row = |inner: String| format!("<div class=\"flex items-center gap-2\">{inner}</div>");
    let note = |key: &str| {
        format!(
            "<p class=\"text-secondary text-xs\">{}</p>",
            escape(&t(key))
        )
    };
    let placeholder = |key: &str| t(key);

    let mut body = String::new();
    body.push_str(&row(number(
        "available_credit",
        "credit_cards.form.available_credit",
        &placeholder("credit_cards.form.available_credit_placeholder"),
        &values.available_credit,
        Some("0"),
        None,
        "any",
    ) + &number(
        "credit_limit",
        "credit_cards.form.credit_limit",
        &placeholder("credit_cards.form.credit_limit_placeholder"),
        &values.credit_limit,
        Some("0"),
        None,
        "0.01",
    )));
    let apr_label = if values.intro_apr_saved {
        "credit_cards.form.intro_apr"
    } else {
        "credit_cards.form.apr"
    };
    body.push_str(&row(number(
        "minimum_payment",
        "credit_cards.form.minimum_payment",
        &placeholder("credit_cards.form.minimum_payment_placeholder"),
        &values.minimum_payment,
        Some("0"),
        None,
        "any",
    ) + &number(
        "apr",
        apr_label,
        &placeholder("credit_cards.form.apr_placeholder"),
        &values.apr,
        Some("0"),
        None,
        "0.01",
    )));
    body.push_str(&format!(
        "<div class=\"space-y-1\">{}{}</div>",
        row(number(
            "minimum_payment_percent",
            "credit_cards.form.minimum_payment_percent",
            &placeholder("credit_cards.form.minimum_payment_percent_placeholder"),
            &values.minimum_payment_percent,
            Some("0"),
            Some("100"),
            "0.01",
        ) + &number(
            "minimum_payment_floor",
            "credit_cards.form.minimum_payment_floor",
            &placeholder("credit_cards.form.minimum_payment_floor_placeholder"),
            &values.minimum_payment_floor,
            Some("0"),
            None,
            "0.01",
        ),),
        note("credit_cards.form.minimum_payment_rule_description"),
    ));
    body.push_str(&format!(
        "<div class=\"space-y-1\">{}{}</div>",
        row(builder
            .date_field(
                "intro_apr_expires_on",
                &Field::new()
                    .label(&t("credit_cards.form.intro_apr_expires_on"))
                    .value(&values.intro_apr_expires_on),
            )
            .0
            + &number(
                "after_intro_apr",
                "credit_cards.form.after_intro_apr",
                &placeholder("credit_cards.form.after_intro_apr_placeholder"),
                &values.after_intro_apr,
                Some("0"),
                None,
                "0.01",
            ),),
        note("credit_cards.form.intro_apr_description"),
    ));

    let labels: Vec<String> = DAY_COUNT_BASES
        .iter()
        .map(|(name, _)| t(&format!("credit_cards.form.day_count_convention_{name}")))
        .collect();
    let choices: Vec<(&str, &str)> = labels
        .iter()
        .map(String::as_str)
        .zip(DAY_COUNT_BASES.iter().map(|(name, _)| *name))
        .collect();
    let selected = if values.day_count_convention.is_empty() {
        DAY_COUNT_BASES[0].0
    } else {
        values.day_count_convention.as_str()
    };
    body.push_str(
        &builder
            .select(
                "day_count_convention",
                &choices,
                &Field::new()
                    .label(&t("credit_cards.form.day_count_convention"))
                    .help_text(&t("credit_cards.form.day_count_convention_hint"))
                    .selected(selected),
            )
            .0,
    );

    body.push_str(&row(builder
        .date_field(
            "expiration_date",
            &Field::new()
                .label(&t("credit_cards.form.expiration_date"))
                .value(&values.expiration_date),
        )
        .0
        + &number(
            "annual_fee",
            "credit_cards.form.annual_fee",
            &placeholder("credit_cards.form.annual_fee_placeholder"),
            &values.annual_fee,
            Some("0"),
            None,
            "any",
        )));

    // The two days that make up the statement cycle. Only the close day is load-bearing, so the due
    // day is allowed to stand on its own for a card whose close day came from a provider.
    let day_labels: Vec<(String, String)> = (1..=31)
        .map(|day| (localized_ordinal(day), day.to_string()))
        .collect();
    let day_choices: Vec<(&str, &str)> = day_labels
        .iter()
        .map(|(label, value)| (label.as_str(), value.as_str()))
        .collect();
    let day_select = |name: &str, label: &str, selected: &str| {
        builder
            .select(
                name,
                &day_choices,
                &Field::new()
                    .label(&t(label))
                    .include_blank()
                    .selected(selected),
            )
            .0
    };
    body.push_str(&format!(
        "<div class=\"space-y-1\">{}{}</div>",
        row(day_select(
            "statement_close_day",
            "credit_cards.form.statement_close_day",
            &values.statement_close_day,
        ) + &day_select("due_day", "credit_cards.form.due_day", &values.due_day),),
        note("credit_cards.form.statement_cycle_description"),
    ));
    body.push_str(
        &builder
            .number_field(
                "due_days_after_close",
                &Field::new()
                    .label(&t("credit_cards.form.due_days_after_close"))
                    .help_text(&t("credit_cards.form.due_days_after_close_hint"))
                    .value(&values.due_days_after_close)
                    .attr("min", 1)
                    .attr("max", 60)
                    .attr("step", 1),
            )
            .0,
    );

    Html::raw(format!(
        "{}<div class=\"space-y-2\">{body}</div>",
        ruler(Some("my-4")).0
    ))
}
