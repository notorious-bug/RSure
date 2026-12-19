//! Sure's `loans/tabs/_overview`: the loan's terms as summary cards, then the repayment progress,
//! then the link to edit the loan. Every date-sensitive figure answers for one reference date, the
//! page's `as_of`.

use chrono::{NaiveDate, Utc};
use kernel::AppState;
use kernel::db::Db;
use kernel::hooks::AccountContext;
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::ds::link::Link;
use ui::html::escape;
use ui::i18n::{t, t_with};
use uuid::Uuid;

use super::{
    family_today, leverage_band_key, load, money_text, number_to_percentage, pluralize,
    summary_card, user_preview_enabled,
};
use crate::engine::paid_breakdown::PaidBreakdown;
use crate::helpers::{loan_leverage_band_class, titleize};
use crate::loan::Loan;
use crate::web::tabs::repayment_progress;

/// The account page's Overview tab.
pub async fn render(state: AppState, context: AccountContext) -> anyhow::Result<String> {
    let today = family_today(&state.db, context.family_id, Utc::now()).await?;
    render_partial(
        &state.db,
        context.family_id,
        context.user_id,
        context.account_id,
        today,
        today,
    )
    .await
}

/// The Overview for `account` at `as_of`, with `today` the date the ledger is read up to (Sure's
/// `Date.current`). The viewing user decides whether the paid card shows; a user with previews off,
/// or a family without them, sees no paid card.
pub async fn render_partial(
    db: &Db,
    family: Uuid,
    user: Option<Uuid>,
    account: Uuid,
    as_of: NaiveDate,
    today: NaiveDate,
) -> anyhow::Result<String> {
    let Some(loan) = load(db, family, account, today).await? else {
        return Ok(String::new());
    };
    let paid = if user_preview_enabled(db, user).await? {
        loan.paid_breakdown(db, as_of, today).await?
    } else {
        None
    };
    Ok(overview(&loan, as_of, paid.as_ref()))
}

fn overview(loan: &Loan, as_of: NaiveDate, paid: Option<&PaidBreakdown>) -> String {
    let schedule = loan.amortization_schedule();
    let balance = loan
        .account
        .as_ref()
        .and_then(|account| account.balance)
        .unwrap_or(Decimal::ZERO);
    let currency = loan.currency().unwrap_or("USD");
    let mut cards = String::new();

    cards.push_str(&summary_card(
        &t("loans.tabs.overview.original_principal"),
        &escape(&money_text(loan.original_balance())),
    ));
    cards.push_str(&summary_card(
        &t("loans.tabs.overview.remaining_principal"),
        &escape(&money_text(Some(Money::new(balance, currency)))),
    ));

    // The rate in force today, not the one the loan was written at (see the Sure partial's note).
    let rate = match loan.current_variable_rate(as_of) {
        Some(rate) => number_to_percentage(rate, 3, false),
        None => t("loans.tabs.overview.unknown"),
    };
    cards.push_str(&summary_card(
        &t("loans.tabs.overview.interest_rate"),
        &escape(&rate),
    ));

    let payment = if loan.is_variable_rate_type() {
        match schedule
            .as_ref()
            .and_then(|schedule| schedule.payment_in_force(as_of))
        {
            Some(payment) => money_text(Some(payment)),
            None => t("loans.tabs.overview.not_applicable"),
        }
    } else if let Some(monthly) = loan.monthly_payment() {
        money_text(Some(monthly))
    } else {
        t("loans.tabs.overview.unknown")
    };
    cards.push_str(&summary_card(
        &t("loans.tabs.overview.monthly_payment"),
        &escape(&payment),
    ));

    let term = match loan.term_months {
        Some(months) if months < 12 => pluralize(i64::from(months), "month"),
        Some(months) => pluralize(i64::from(months / 12), "year"),
        None => t("loans.tabs.overview.unknown"),
    };
    cards.push_str(&summary_card(
        &t("loans.tabs.overview.term"),
        &escape(&term),
    ));

    let original_payoff = schedule
        .as_ref()
        .and_then(|schedule| schedule.payoff_date())
        .map(|date| kernel::i18n::l_date(date, "long"))
        .unwrap_or_else(|| t("loans.tabs.overview.unknown"));
    cards.push_str(&summary_card(
        &t("loans.tabs.overview.original_payoff_date"),
        &escape(&original_payoff),
    ));

    let rate_type = loan
        .rate_type
        .as_deref()
        .filter(|rate_type| !rate_type.is_empty())
        .map(titleize)
        .unwrap_or_else(|| t("loans.tabs.overview.unknown"));
    cards.push_str(&summary_card(
        &t("loans.tabs.overview.type"),
        &escape(&rate_type),
    ));

    // What the loan costs in total: the Schedule tab's figure plus any premium, titled so the two
    // tabs' figures read apart when both are on the page.
    let total_title = if loan.insurance().is_some() {
        t("loans.tabs.overview.total_cost_with_insurance")
    } else {
        t("loans.tabs.overview.total_cost")
    };
    let total_cost = loan
        .total_cost()
        .map(|cost| money_text(Some(cost)))
        .unwrap_or_else(|| t("loans.tabs.overview.unknown"));
    cards.push_str(&summary_card(&total_title, &escape(&total_cost)));

    if loan.insurance().is_some() {
        cards.push_str(&summary_card(
            &t("loans.tabs.overview.total_insurance"),
            &escape(&money_text(Some(loan.total_insurance()))),
        ));
    } else if let Some(rate) = loan.insurance_rate.filter(|rate| *rate > Decimal::ZERO) {
        let text = t_with(
            "loans.tabs.overview.insurance_rate_only",
            &[(
                "rate",
                &number_to_percentage(rate, 3, true) as &dyn std::fmt::Display,
            )],
        );
        cards.push_str(&summary_card(
            &t("loans.tabs.overview.total_insurance"),
            &escape(&text),
        ));
    }

    if let Some(ratio) = loan.initial_leverage_ratio() {
        let band = loan.leverage_band();
        let band_key = band.map(leverage_band_key).unwrap_or("conservative");
        let multiple = t_with(
            "loans.tabs.overview.leverage_multiple",
            &[("ratio", &format!("{ratio:.1}") as &dyn std::fmt::Display)],
        );
        // Loan-to-value rides on the same down payment, so it shares this card.
        let loan_to_value = loan.loan_to_value_percentage().map(|percentage| {
            let text = t_with(
                "loans.tabs.overview.loan_to_value",
                &[(
                    "percentage",
                    &number_to_percentage(
                        Decimal::from_f64_retain(percentage).unwrap_or_default(),
                        1,
                        false,
                    ) as &dyn std::fmt::Display,
                )],
            );
            format!(
                "<span class=\"block text-sm text-secondary\">{}</span>",
                escape(&text)
            )
        });
        let content = format!(
            "<span class=\"{}\">{} <span class=\"text-sm\">{}</span></span>{}",
            loan_leverage_band_class(band),
            escape(&multiple),
            escape(&t(&format!("loans.tabs.overview.leverage_band_{band_key}"))),
            loan_to_value.unwrap_or_default(),
        );
        cards.push_str(&summary_card(&t("loans.tabs.overview.leverage"), &content));
    }

    let edit = Link::new()
        .text(&t("loans.tabs.overview.edit_loan_details"))
        .href(&format!("/loans/{}/edit", loan.id))
        .variant("ghost")
        .frame("modal")
        .render()
        .0;

    format!(
        "<div class=\"@container\">\
         <div class=\"grid grid-cols-1 gap-2 @lg:grid-cols-2 @3xl:grid-cols-3 wrap-anywhere\">{cards}</div>\
         </div>\
         {progress}\
         <div class=\"flex justify-center py-8\">{edit}</div>",
        progress = repayment_progress::render(loan, as_of, paid),
    )
}
