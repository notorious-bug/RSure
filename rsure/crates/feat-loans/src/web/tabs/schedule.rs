//! Sure's `loans/tabs/_schedule`: the contract's figures (opening or monthly payment, total interest,
//! total cost), the forecasted payoff date from today's balance, and the repayment table. Shown only
//! for an amortizable loan.

use chrono::{NaiveDate, Utc};
use kernel::AppState;
use kernel::db::Db;
use kernel::hooks::AccountContext;
use uuid::Uuid;

use super::payments_table;
use super::{family_today, load, money_text, summary_card};
use ui::html::escape;
use ui::i18n::{t, t_with};

/// The Schedule tab shows for a loan that can be amortized (Sure's `amortizable?`).
pub async fn visible(state: AppState, context: AccountContext) -> anyhow::Result<bool> {
    let today = family_today(&state.db, context.family_id, Utc::now()).await?;
    Ok(
        load(&state.db, context.family_id, context.account_id, today)
            .await?
            .is_some_and(|loan| loan.is_amortizable()),
    )
}

/// The account page's Schedule tab.
pub async fn render(state: AppState, context: AccountContext) -> anyhow::Result<String> {
    let today = family_today(&state.db, context.family_id, Utc::now()).await?;
    render_partial(
        &state.db,
        context.family_id,
        context.account_id,
        today,
        today,
    )
    .await
}

/// The Schedule for `account` at `as_of`, with `today` the date the forecast is read from.
pub async fn render_partial(
    db: &Db,
    family: Uuid,
    account: Uuid,
    as_of: NaiveDate,
    today: NaiveDate,
) -> anyhow::Result<String> {
    let Some(loan) = load(db, family, account, today).await? else {
        return Ok(String::new());
    };
    let Some(schedule) = loan.amortization_schedule() else {
        return Ok(String::new());
    };
    let projection = loan.payoff_projection(as_of, None, "monthly")?;

    let opening_title = if schedule.re_amortising() {
        t("loans.tabs.schedule.opening_payment")
    } else {
        t("loans.tabs.schedule.monthly_payment")
    };
    let forecast = if let Some(date) = projection.payoff_date() {
        kernel::i18n::l_date(date, "long")
    } else if projection.applicable() {
        t("loans.tabs.schedule.forecasted_payoff_not_converged")
    } else {
        t("loans.tabs.schedule.not_applicable")
    };

    let cards = [
        super::summary_card(
            &opening_title,
            &escape(&money_text(Some(schedule.periodic_payment()))),
        ),
        summary_card(
            &t("loans.tabs.schedule.total_interest"),
            &escape(&money_text(Some(schedule.total_interest()))),
        ),
        summary_card(
            &t("loans.tabs.schedule.total_cost"),
            &escape(&money_text(Some(schedule.total_paid()))),
        ),
        summary_card(
            &t("loans.tabs.schedule.forecasted_payoff_date"),
            &escape(&forecast),
        ),
    ]
    .concat();

    let origination = loan
        .origination_date()
        .map(|date| kernel::i18n::l_date(date, "long"))
        .unwrap_or_default();
    let description = t_with(
        "loans.tabs.schedule.description",
        &[("start_date", &origination as &dyn std::fmt::Display)],
    );
    let variable_notice = if loan.is_variable_rate_type() {
        format!(
            "<p class=\"text-sm text-secondary\">{}</p>",
            escape(&t("loans.tabs.schedule.variable_rate_notice"))
        )
    } else {
        String::new()
    };

    Ok(format!(
        "<div class=\"@container space-y-4\">\
         <div class=\"grid grid-cols-1 gap-2 wrap-anywhere @lg:grid-cols-2 @4xl:grid-cols-4\">{cards}</div>\
         <p class=\"text-sm text-secondary\">{description}</p>\
         {variable_notice}\
         {table}\
         </div>",
        description = escape(&description),
        table = payments_table::render(
            schedule.payments(),
            &t("accounts.show.tabs.schedule"),
            as_of,
        ),
    ))
}
