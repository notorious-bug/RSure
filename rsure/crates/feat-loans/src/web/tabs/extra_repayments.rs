//! Sure's `loans/tabs/_extra_repayments`: what paying an extra amount on top of every repayment does
//! to the payoff date and the interest. The form submits over GET, so the figures are a link that can
//! be shared or reloaded. Shown only for an amortizable loan.

use chrono::{NaiveDate, Utc};
use kernel::AppState;
use kernel::db::Db;
use kernel::hooks::AccountContext;
use ui::ds::button::Button;
use ui::ds::link::Link;
use ui::forms::{Field, FormBuilder};
use ui::html::{Attrs, Html, escape, hidden_field_tag};
use ui::i18n::{t, t_with};
use ui::money_field::MoneyField;
use uuid::Uuid;

use super::payments_table;
use super::{family_today, load, summary_card};
use crate::engine::extra_repayment::{ExtraRepayment, FREQUENCIES};
use crate::engine::payoff_projection::PayoffProjection;
use crate::loan::Loan;

const TAB: &str = "extra_repayments";
const FIELD: &str = "extra_payment";

/// The Extra repayments tab shows for a loan that can be amortized (Sure's `amortizable?`).
pub async fn visible(state: AppState, context: AccountContext) -> anyhow::Result<bool> {
    let today = family_today(&state.db, context.family_id, Utc::now()).await?;
    Ok(
        load(&state.db, context.family_id, context.account_id, today)
            .await?
            .is_some_and(|loan| loan.is_amortizable()),
    )
}

/// The account page's Extra repayments tab.
pub async fn render(state: AppState, context: AccountContext) -> anyhow::Result<String> {
    let today = family_today(&state.db, context.family_id, Utc::now()).await?;
    render_partial(
        &state.db,
        context.family_id,
        context.account_id,
        today,
        &context.query,
    )
    .await
}

/// The extra the request asks to model, read from the form's `extra_payment[amount]` and
/// `extra_payment[frequency]` params. A param of any other shape (a scalar where the form sends a
/// hash, or an array) is not one of these keys, so it is no extra rather than an error.
pub fn extra_from_query(query: &[(String, String)], currency: &str) -> ExtraRepayment {
    ExtraRepayment::new(
        last_param(query, &format!("{FIELD}[amount]")),
        currency,
        last_param(query, &format!("{FIELD}[frequency]")),
    )
}

/// The value of the last `key` in the query, as Rack keeps the last of a repeated key.
fn last_param<'a>(query: &'a [(String, String)], key: &str) -> Option<&'a str> {
    query
        .iter()
        .rev()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

/// The currency an extra is modelled in: the loan's own.
pub fn currency_of(loan: &Loan) -> &str {
    loan.currency().unwrap_or("USD")
}

/// The Extra repayments tab for `account` on `today`, given the request's query.
pub async fn render_partial(
    db: &Db,
    family: Uuid,
    account: Uuid,
    today: NaiveDate,
    query: &[(String, String)],
) -> anyhow::Result<String> {
    let Some(loan) = load(db, family, account, today).await? else {
        return Ok(String::new());
    };
    let projection = loan.payoff_projection(today, None, "monthly")?;
    let extra = extra_from_query(query, currency_of(&loan));
    let extra_projection = extra
        .amount()
        .map(|amount| loan.payoff_projection(today, Some(amount), extra.frequency()))
        .transpose()?;

    let body = if projection.applicable() {
        format!(
            "{form}{cards}{notes}{revised}",
            form = form(account, &extra, &loan),
            cards = cards(&projection, extra_projection.as_ref()),
            notes = notes(&loan, &projection, extra_projection.as_ref(), &extra),
            revised = revised_schedule(extra_projection.as_ref(), today),
        )
    } else {
        // Repaid, or past the last scheduled repayment with a balance still owing: the second is not
        // repaid and must not read as if it were.
        let key = if projection.settled() {
            "loans.tabs.extra_repayments.not_applicable"
        } else {
            "loans.tabs.extra_repayments.no_scheduled_repayments"
        };
        format!(
            "<p class=\"text-sm text-secondary\" data-testid=\"extra-not-applicable\">{}</p>",
            escape(&t(key))
        )
    };

    Ok(format!(
        "<div class=\"@container space-y-4\">\
         <p class=\"text-sm text-secondary\">{intro}</p>\
         {body}\
         </div>",
        intro = escape(&t("loans.tabs.extra_repayments.intro")),
    ))
}

/// The form: the shared money field with the loan's currency fixed, a frequency select, and the
/// design system's form actions.
fn form(account: Uuid, extra: &ExtraRepayment, loan: &Loan) -> String {
    let fields = FormBuilder::new(FIELD);
    let amount_invalid = extra.errors().iter().any(|error| error.field == "amount");
    let frequency_invalid = extra
        .errors()
        .iter()
        .any(|error| error.field == "frequency");
    let amount_error_id = format!("extra_amount_error_account_{account}");
    let frequency_error_id = format!("extra_frequency_error_account_{account}");

    let mut amount = MoneyField::new(&fields, "amount")
        .label(&t("loans.tabs.extra_repayments.amount_label"))
        .currency_value(currency_of(loan))
        .disable_currency()
        .placeholder(&t("loans.tabs.extra_repayments.amount_placeholder"))
        .min(0)
        .input_class("privacy-sensitive privacy-sensitive-interactive");
    if let Some(value) = extra.field_value() {
        amount = amount.value_decimal(value);
    }
    if amount_invalid {
        amount = amount
            .aria("invalid", "true")
            .aria("describedby", &amount_error_id);
    }
    let amount = amount.render().0;

    let choices: Vec<(String, String)> = FREQUENCIES
        .iter()
        .map(|frequency| {
            (
                t(&format!(
                    "loans.tabs.extra_repayments.frequencies.{frequency}"
                )),
                frequency.to_string(),
            )
        })
        .collect();
    let choice_refs: Vec<(&str, &str)> = choices
        .iter()
        .map(|(label, value)| (label.as_str(), value.as_str()))
        .collect();
    let mut frequency_field = Field::new()
        .label(&t("loans.tabs.extra_repayments.frequency_label"))
        .selected(extra.frequency());
    if frequency_invalid {
        frequency_field = frequency_field
            .attr("aria-invalid", "true")
            .attr("aria-describedby", &frequency_error_id);
    }
    let frequency = fields.select("frequency", &choice_refs, &frequency_field).0;

    let amount_error = if amount_invalid {
        format!(
            "<p id=\"{amount_error_id}\" class=\"text-xs text-destructive\" data-testid=\"extra-amount-error\">{}</p>",
            escape(&message(extra, "amount"))
        )
    } else {
        String::new()
    };
    let frequency_error = if frequency_invalid {
        format!(
            "<p id=\"{frequency_error_id}\" class=\"text-xs text-destructive\" data-testid=\"extra-frequency-error\">{}</p>",
            escape(&message(extra, "frequency"))
        )
    } else {
        String::new()
    };

    // One action is the form's full-width primary submit. With Clear it is a right-aligned pair,
    // Clear first as a ghost link and Apply the primary submit.
    let actions = if extra.input().is_empty() {
        fields.submit(&t("loans.tabs.extra_repayments.apply")).0
    } else {
        let clear = Link::new()
            .text(&t("loans.tabs.extra_repayments.clear"))
            .href(&format!("/accounts/{account}?tab={TAB}"))
            .variant("ghost")
            .render()
            .0;
        let apply = Button::new()
            .text(&t("loans.tabs.extra_repayments.apply"))
            .attr("type", "submit")
            .render()
            .0;
        format!("<div class=\"flex justify-end gap-2\">{clear}{apply}</div>")
    };

    let tab = hidden_field_tag("tab", TAB).0;
    let grid =
        format!("<div class=\"grid grid-cols-1 sm:grid-cols-2 gap-2\">{amount}{frequency}</div>");
    fields
        .form_with(
            &format!("/accounts/{account}"),
            "get",
            &Attrs::new()
                .set("id", "extra_repayments_form")
                .set("class", "space-y-2")
                .data("turbo_action", "advance"),
            |_| {
                Html::raw(format!(
                    "{tab}{grid}{amount_error}{frequency_error}{actions}"
                ))
            },
        )
        .0
}

/// The refused field's message, from the model's validation.
fn message(extra: &ExtraRepayment, field: &str) -> String {
    extra
        .errors()
        .iter()
        .find(|error| error.field == field)
        .map(|error| error.message.clone())
        .unwrap_or_default()
}

/// The figures: the payoff with the extra beside the interest it saves, and the total still to repay.
/// Each comparison is against paying no extra.
fn cards(projection: &PayoffProjection<'_>, extra: Option<&PayoffProjection<'_>>) -> String {
    let mut out = String::new();
    if let Some(extra) = extra
        && let Some(payoff) = extra.payoff_date()
    {
        let mut content = format!(
            "<span data-testid=\"extra-payoff-date\">{}</span>",
            escape(&kernel::i18n::l_date(payoff, "long")),
        );
        if let Some(sooner) = extra.months_sooner_than(projection) {
            content.push_str(&format!(
                "<span class=\"block text-xs text-secondary mt-1\" data-testid=\"extra-months-sooner\">{}</span>",
                escape(&t_with(
                    "loans.tabs.extra_repayments.months_sooner",
                    &[("count", &sooner as &dyn std::fmt::Display)],
                )),
            ));
        }
        out.push_str(&summary_card(
            &t("loans.tabs.extra_repayments.payoff_with_extra"),
            &content,
        ));

        if let Some(saved) = extra.interest_saved_versus(projection) {
            out.push_str(&summary_card(
                &t("loans.tabs.extra_repayments.interest_saved"),
                &format!(
                    "<span data-testid=\"extra-interest-saved\">{}</span>",
                    escape(&saved.format())
                ),
            ));
        }
    }

    // The total still to repay: with the extra when one applies, and the saving against paying no
    // extra beneath it.
    let costed = extra.unwrap_or(projection);
    let content = match costed.total_cost() {
        Some(total) => {
            let mut content = format!(
                "<span class=\"privacy-sensitive\" data-testid=\"total-cost\">{}</span>",
                escape(&total.format()),
            );
            if let Some(saved) = extra.and_then(|extra| extra.total_cost_saved_versus(projection)) {
                content.push_str(&format!(
                    "<span class=\"block text-xs text-secondary mt-1 privacy-sensitive\" data-testid=\"total-cost-saved\">{}</span>",
                    escape(&t_with(
                        "loans.tabs.extra_repayments.total_cost_saved",
                        &[("amount", &saved.format() as &dyn std::fmt::Display)],
                    )),
                ));
            }
            content
        }
        None => escape(&t("loans.tabs.extra_repayments.total_cost_not_cleared")),
    };
    out.push_str(&summary_card(
        &t("loans.tabs.extra_repayments.total_cost"),
        &content,
    ));

    format!(
        "<div class=\"grid grid-cols-1 @lg:grid-cols-3 gap-2\" data-testid=\"extra-cards\">{out}</div>"
    )
}

/// The notes under the cards: why a comparison is missing, the basis it is made on, the dated note
/// for a weekly or fortnightly extra, and the variable-rate notice.
fn notes(
    loan: &Loan,
    projection: &PayoffProjection<'_>,
    extra: Option<&PayoffProjection<'_>>,
    repayment: &ExtraRepayment,
) -> String {
    let mut out = String::new();
    if let Some(extra) = extra {
        if !extra.converged() {
            out.push_str(&format!(
                "<p class=\"text-sm text-secondary\" data-testid=\"extra-not-cleared\">{}</p>",
                escape(&t("loans.tabs.extra_repayments.extra_not_cleared")),
            ));
        } else if !projection.converged() {
            let balloon = projection.balloon_amount().format();
            out.push_str(&format!(
                "<p class=\"text-sm text-secondary privacy-sensitive\" data-testid=\"baseline-not-cleared\">{}</p>",
                escape(&t_with(
                    "loans.tabs.extra_repayments.baseline_not_cleared",
                    &[("balloon", &balloon as &dyn std::fmt::Display)],
                )),
            ));
        } else {
            out.push_str(&format!(
                "<p class=\"text-xs text-secondary\">{}</p>",
                escape(&t("loans.tabs.extra_repayments.comparison_basis")),
            ));
            if repayment.frequency() != "monthly" {
                out.push_str(&format!(
                    "<p class=\"text-xs text-secondary\" data-testid=\"extra-dated-note\">{}</p>",
                    escape(&t("loans.tabs.extra_repayments.dated_note")),
                ));
            }
        }
    }
    if loan.is_variable_rate_type() {
        out.push_str(&format!(
            "<p class=\"text-xs text-secondary\">{}</p>",
            escape(&t("loans.tabs.extra_repayments.variable_rate_notice")),
        ));
    }
    out
}

/// The revised schedule under the form, for an extra that clears the loan: the repayments with the
/// extra, numbered and dated as the Schedule tab has them. A loan the extra does not clear has no
/// payoff date to end at, so it has none.
fn revised_schedule(extra: Option<&PayoffProjection<'_>>, as_of: NaiveDate) -> String {
    let Some(extra) = extra.filter(|extra| extra.converged()) else {
        return String::new();
    };
    format!(
        "<p class=\"text-sm text-secondary\">{intro}</p>\
         <div data-testid=\"revised-schedule\">{table}</div>",
        intro = escape(&t("loans.tabs.extra_repayments.revised_schedule_intro")),
        table = payments_table::render_revised(
            &extra.revised_schedule(),
            &t("loans.tabs.extra_repayments.revised_schedule"),
            as_of,
        ),
    )
}
