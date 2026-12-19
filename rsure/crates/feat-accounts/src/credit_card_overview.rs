//! The credit card Overview tab (Sure's `credit_cards/tabs/_overview`): the statement balance and
//! what has been charged since it closed, the APR card, the minimum-payment comparison, and the
//! scheduled payment. It is registered with the account-tab hook for credit cards, after the
//! activity tab, as Sure's `AccountPage#tabs` orders them.

use chrono::{DateTime, NaiveDate, Utc};
use kernel::AppState;
use kernel::hooks::{AccountContext, AccountTab, Hooks};
use kernel::models::AccountableType;
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::ds::alert::Alert;
use ui::ds::link::Link;
use ui::ds::simple::EmptyState;
use ui::helpers::format_date;
use ui::html::{Html, escape};
use ui::i18n::{t, t_with};

use crate::credit_card_statement::{
    self as statement, Card, Status, Summary, grace_applies, shortfall,
};

pub fn register(hooks: &mut Hooks) {
    hooks.add_account_tab(
        &[AccountableType::CreditCard],
        AccountTab::new("overview", "accounts.show.tabs.overview", 1, render),
    );
}

async fn render(state: AppState, context: AccountContext) -> anyhow::Result<String> {
    render_at(state, context, Utc::now()).await
}

/// The Overview with the clock given. "Today" is the family's local date at `now`, the one date
/// every figure on the tab is read against.
pub async fn render_at(
    state: AppState,
    context: AccountContext,
    now: DateTime<Utc>,
) -> anyhow::Result<String> {
    let timezone: Option<String> =
        sqlx::query_scalar("SELECT timezone FROM families WHERE id = $1")
            .bind(context.family_id)
            .fetch_optional(&state.db)
            .await?
            .flatten();
    let today = kernel::period::today_in_at(timezone.as_deref().unwrap_or(""), now);

    let Some(card) = Card::load(&state.db, context.account_id, context.family_id).await? else {
        return Ok(String::new());
    };
    // The limit stands apart from the statement cycle: how much of it the balance uses is known
    // whether or not the cycle is set. It is the one figure that does not follow `today`:
    // utilization reads the live balance.
    let limit = limit_card(&card);
    let Some(summary) = statement::summary(&state.db, &card, today).await? else {
        return Ok(format!("{limit}{}", no_cycle(&card)));
    };
    Ok(format!("{limit}{}", overview(&card, &summary, today).0))
}

/// The credit limit and how much of it the balance uses, or nothing without a positive limit.
fn limit_card(card: &Card) -> String {
    let (Some(limit), Some(utilization)) = (card.credit_limit, card.utilization_percent()) else {
        return String::new();
    };
    let percent = percentage_stripped(utilization, 1);
    let details = format!(
        "<span class=\"mt-2 block text-sm text-secondary privacy-sensitive\">{}</span>",
        escape(&t_with(
            "credit_cards.tabs.overview.utilization",
            &[("percent", &percent)],
        ))
    );
    format!(
        "<div class=\"mb-2\">{}</div>",
        summary_card(
            &t("credit_cards.tabs.overview.credit_limit"),
            &money(limit, card),
            &details,
        )
    )
}

fn overview(card: &Card, summary: &Summary, today: NaiveDate) -> Html {
    let due_for_last_balance = summary.due_for_closed_bill();
    let show_apr = card.apr.is_some();
    let grid_class = if show_apr {
        "grid grid-cols-1 gap-2 sm:grid-cols-2 @3xl:grid-cols-3"
    } else {
        "grid grid-cols-1 gap-2 sm:grid-cols-2"
    };

    let mut grid = String::new();
    grid.push_str(&bill_card(card, summary, today, due_for_last_balance));
    grid.push_str(&since_last_card(card, summary, today, due_for_last_balance));
    if show_apr {
        grid.push_str(&apr_card(card, summary, today));
    }

    let mut out = format!(
        "<div class=\"@container\"><div class=\"{grid_class}\" data-testid=\"credit-card-summary-grid\">{grid}</div></div>"
    );

    // The minimum payment earns its place here only as this comparison.
    if shortfall(summary) {
        out.push_str(&alert("warning", &shortfall_text(card, summary)));
    }

    // A cycle whose totals are unknown says so, rather than quoting zero for them.
    if summary.accrued.is_none() || summary.balance.is_none() {
        out.push_str(&alert(
            "info",
            &t("credit_cards.tabs.overview.multi_currency_unavailable"),
        ));
    }

    out.push_str(&format!(
        "<div class=\"flex justify-center py-8\">{}</div>",
        edit_link(card, "ghost").0
    ));
    Html::raw(out)
}

/// The warning under the cards: what is still unpaid, or the minimum against the statement.
fn shortfall_text(card: &Card, summary: &Summary) -> String {
    let overdue = summary.status == Some(Status::Overdue);
    // An earlier statement still open sets the due date, so once it is overdue that bill, not this
    // one, is what has gone unpaid.
    if let (true, true, Some(remaining), Some(due)) = (
        summary.partly_paid(),
        overdue,
        summary.earlier_bill_remaining,
        summary.due_date,
    ) {
        return t_with(
            "credit_cards.tabs.overview.earlier_unpaid_after_due_date",
            &[
                ("remaining", &money(remaining, card)),
                ("date", &long_date(due)),
            ],
        );
    }
    if let (true, Some(remaining)) = (summary.partly_paid(), summary.remaining) {
        let key = if overdue {
            "credit_cards.tabs.overview.unpaid_after_due_date"
        } else {
            "credit_cards.tabs.overview.unpaid_after_payment"
        };
        return t_with(key, &[("remaining", &money(remaining, card))]);
    }
    let amount =
        |value: Option<Decimal>| value.map_or_else(String::new, |value| money(value, card));
    t_with(
        "credit_cards.tabs.overview.above_minimum",
        &[
            ("balance", &amount(summary.balance)),
            ("minimum", &amount(summary.minimum)),
        ],
    )
}

fn alert(variant: &str, text: &str) -> String {
    format!(
        "<div class=\"mt-2\">{}</div>",
        Alert::new()
            .variant(variant)
            .content(Html::text(text))
            .render()
            .0
    )
}

/// The bill: what is still owed on the closed statement, after payments since it closed, and the
/// figures that bear on paying it: its due date, the minimum, grace, and the part of a printed
/// statement the account's records do not hold.
fn bill_card(card: &Card, summary: &Summary, today: NaiveDate, due_for_last: bool) -> String {
    let mut body = String::new();
    if let (Some(due), true) = (summary.due_date, due_for_last) {
        let days = (due - today).num_days();
        let overdue = summary.status == Some(Status::Overdue);
        let class = if overdue {
            "block text-destructive"
        } else {
            "block"
        };
        let text = if days < 0 {
            due_overdue(due, days.abs())
        } else {
            due_on(due, days)
        };
        body.push_str(&format!("<span class=\"{class}\">{}</span>", escape(&text)));
        if let Some(remaining) = summary.earlier_bill_remaining {
            body.push_str(&format!(
                "<span class=\"block privacy-sensitive\" data-testid=\"earlier-bill-remaining\">{}</span>",
                escape(&t_with(
                    "credit_cards.tabs.overview.earlier_bill_remaining",
                    &[("amount", &money(remaining, card))],
                ))
            ));
        } else if summary.earlier_bill_unknown() {
            body.push_str(&format!(
                "<span class=\"block\" data-testid=\"earlier-bill-unknown\">{}</span>",
                escape(&t("credit_cards.tabs.overview.earlier_bill_unknown"))
            ));
        }
    }
    // A computed minimum is read against this statement, so it sits on it. A fixed one only means
    // something as the comparison below the cards. One Plaid reported is the bank's figure, and
    // says so; when it is zero, no minimum is due, so none is shown.
    if let (Some(_), Some(minimum)) = (card.minimum_payment_percent, summary.minimum) {
        let label = if summary.minimum_from_bank {
            "credit_cards.tabs.overview.bank_minimum_label"
        } else {
            "credit_cards.tabs.overview.minimum_label"
        };
        body.push_str(&line_with_testid(
            "statement-minimum",
            &t(label),
            &money(minimum, card),
        ));
    } else if summary.balance.is_none() && card.percentage_minimum() && !summary.minimum_from_bank {
        body.push_str(&line_with_testid(
            "statement-minimum",
            &t("credit_cards.tabs.overview.minimum_label"),
            &t("credit_cards.tabs.overview.unknown"),
        ));
    }
    if grace_applies(card, summary, today)
        && let (Some(remaining), Some(due)) = (summary.remaining, summary.due_date)
    {
        {
            body.push_str(&format!(
                "<span class=\"block\" data-testid=\"grace-line\">{}</span>",
                escape(&t_with(
                    "credit_cards.tabs.overview.grace_line",
                    &[
                        ("amount", &money(remaining, card)),
                        ("date", &long_date(due))
                    ],
                ))
            ));
        }
    }
    match summary.status {
        Some(Status::Paid) => body.push_str(&format!(
            "<span class=\"block text-success\">{}</span>",
            escape(&t("credit_cards.tabs.overview.status_paid"))
        )),
        Some(Status::Partial) => body.push_str(&format!(
            "<span class=\"block\">{}</span>",
            escape(&t("credit_cards.tabs.overview.status_partial"))
        )),
        _ => {}
    }
    if let Some(scheduled) = &summary.scheduled_payment {
        let amount = money_in(scheduled.amount, &scheduled.currency);
        let date = long_date(scheduled.due_date);
        body.push_str(&format!(
            "<span class=\"block privacy-sensitive\">{}</span>",
            escape(&t_with(
                "credit_cards.tabs.overview.scheduled_payment",
                &[("amount", &amount), ("date", &date)],
            ))
        ));
    }
    if let Some(gap) = summary.statement_gap.filter(|gap| !gap.is_zero()) {
        let label = if gap < Decimal::ZERO {
            "credit_cards.tabs.overview.statement_gap_on_records"
        } else {
            "credit_cards.tabs.overview.statement_gap"
        };
        body.push_str(&line_with_testid(
            "statement-gap",
            &t(label),
            &money(gap.abs(), card),
        ));
    }
    // An earlier bill sets the deadline, so an unknown amount left on it leaves what is due by
    // then unknown too.
    let value = match summary.remaining {
        Some(remaining) if !summary.earlier_bill_unknown() => money(remaining, card),
        _ => t("credit_cards.tabs.overview.unknown"),
    };
    summary_card(
        &t("credit_cards.tabs.overview.statement_balance"),
        &value,
        &format!("<span class=\"mt-2 block space-y-1 text-sm text-secondary\">{body}</span>"),
    )
}

/// What has been charged or adjusted since the statement closed, and the due and closing dates
/// that come next. A credit reads as a credit, so it does not quote a due date; the forecast of
/// the next statement still shows, with its due date, when a bill is coming.
fn since_last_card(card: &Card, summary: &Summary, today: NaiveDate, due_for_last: bool) -> String {
    let mut body = String::new();
    if summary
        .accrued
        .is_some_and(|accrued| accrued < Decimal::ZERO)
    {
        body.push_str(&format!(
            "<span class=\"block\">{}</span>",
            escape(&t("credit_cards.tabs.overview.credit_toward_next"))
        ));
    } else {
        if let (Some(due), false) = (summary.due_date, due_for_last) {
            body.push_str(&format!(
                "<span class=\"block\">{}</span>",
                escape(&due_on(due, (due - today).num_days()))
            ));
        }
        if let Some(close) = summary.next_close {
            body.push_str(&format!(
                "<span class=\"block\">{}</span>",
                escape(&closes_on(close, (close - today).num_days()))
            ));
        }
    }
    if let (Some(forecast), Some(due)) = (
        summary
            .forecast
            .filter(|forecast| *forecast > Decimal::ZERO),
        summary.next_due_date,
    ) {
        body.push_str(&format!(
            "<span class=\"block privacy-sensitive\" data-testid=\"next-statement\">{}</span>",
            escape(&t_with(
                "credit_cards.tabs.overview.next_statement_forecast",
                &[
                    ("amount", &money(forecast, card)),
                    ("date", &long_date(due))
                ],
            ))
        ));
    }
    if let (Some(charges), Some(applied)) = (summary.charges, summary.payments_applied) {
        body.push_str(&line(
            &t("credit_cards.tabs.overview.charges"),
            &money(charges, card),
        ));
        if applied > Decimal::ZERO {
            body.push_str(&line(
                &t("credit_cards.tabs.overview.payments_applied"),
                &money(applied, card),
            ));
        }
        if let Some(adjustments) = summary.adjustments.filter(|value| !value.is_zero()) {
            body.push_str(&line(
                &t("credit_cards.tabs.overview.balance_updates"),
                &money(adjustments, card),
            ));
        }
    }
    let value = summary.accrued.map_or_else(
        || t("credit_cards.tabs.overview.unknown"),
        |amount| money(amount, card),
    );
    summary_card(
        &t("credit_cards.tabs.overview.since_last_statement"),
        &value,
        &format!("<span class=\"mt-2 block space-y-1 text-sm text-secondary\">{body}</span>"),
    )
}

/// The APR in force today, an intro rate's end, the daily rate, the interest the open cycle costs
/// if the closed statement is not paid in full, and the balance it carries.
fn apr_card(card: &Card, summary: &Summary, today: NaiveDate) -> String {
    let apr = card
        .effective_apr(today)
        .map(|rate| percentage(rate, 3))
        .unwrap_or_default();
    let mut body = String::new();
    if let (Some(expires), Some(after)) = (card.intro_apr_expires_on, card.after_intro_apr)
        && today < expires
    {
        {
            body.push_str(&format!(
                "<span class=\"block\" data-testid=\"intro-apr\">{}</span>",
                escape(&t_with(
                    "credit_cards.tabs.overview.intro_apr_until",
                    &[
                        ("date", &long_date(expires)),
                        ("rate", &percentage(after, 3)),
                        ("count", &(expires - today).num_days()),
                    ],
                ))
            ));
        }
    }
    body.push_str(&line(
        &t("credit_cards.tabs.overview.daily_rate_label"),
        &summary
            .daily_rate
            .map(|rate| percentage(rate, 5))
            .unwrap_or_default(),
    ));
    body.push_str(&line(
        &t("credit_cards.tabs.overview.estimated_interest_label"),
        &interest_if_unpaid(card, summary, today),
    ));
    if summary.interest_awaiting_sync {
        body.push_str(&format!(
            "<span class=\"block text-xs\" data-testid=\"interest-awaiting-sync\">{}</span>",
            escape(&t("credit_cards.tabs.overview.interest_awaiting_sync"))
        ));
    }
    body.push_str(&line(
        &t("credit_cards.tabs.overview.balance_carried_label"),
        &summary.remaining.map_or_else(
            || t("credit_cards.tabs.overview.unknown"),
            |amount| money(amount, card),
        ),
    ));
    let details =
        format!("<span class=\"mt-2 block space-y-1 text-sm text-secondary\">{body}</span>");
    let value = format!("<span data-testid=\"apr-value\">{}</span>", escape(&apr));
    let card_html = summary_card_html(
        &t("credit_cards.tabs.overview.annual_percentage_rate"),
        &value,
        &details,
    );
    format!("<div class=\"col-span-full @3xl:col-span-1\">{card_html}</div>")
}

/// The Overview's interest figure, worded as what the open cycle costs if the closed statement is
/// not paid in full by its due date. A zero figure means grace applies, so it is shown bare.
/// Residual interest, left by an earlier carried statement, accrues however this statement is paid.
fn interest_if_unpaid(card: &Card, summary: &Summary, today: NaiveDate) -> String {
    let Some(interest) = summary.estimated_interest else {
        return t("credit_cards.tabs.overview.unknown");
    };
    let amount = money(interest, card);
    if interest.is_zero() {
        return amount;
    }
    if summary.residual_interest {
        return t_with(
            "credit_cards.tabs.overview.interest_residual",
            &[("amount", &amount)],
        );
    }
    let Some(due) = summary.last_due_date else {
        return t_with(
            "credit_cards.tabs.overview.interest_if_not_paid",
            &[("amount", &amount)],
        );
    };
    let key = if due < today {
        "credit_cards.tabs.overview.interest_not_paid_by"
    } else {
        "credit_cards.tabs.overview.interest_if_not_paid_by"
    };
    t_with(
        key,
        &[
            ("amount", &amount),
            ("date", &format_date(due, "short_with_year", None)),
        ],
    )
}

/// The page shown for a card whose cycle is not set, with the link to set it.
fn no_cycle(card: &Card) -> String {
    format!(
        "{}<div class=\"flex justify-center pb-8\">{}</div>",
        EmptyState::new("calendar", &t("credit_cards.tabs.overview.no_cycle_title"))
            .description(&t("credit_cards.tabs.overview.no_cycle_description"))
            .render()
            .0,
        edit_link(card, "secondary").0
    )
}

/// Sure's `accounts/_summary_card`: a titled figure with its details under it.
fn summary_card(title: &str, value: &str, details: &str) -> String {
    summary_card_html(title, &escape(value), details)
}

/// [`summary_card`] with a value that is already markup.
fn summary_card_html(title: &str, value_html: &str, details: &str) -> String {
    format!(
        "<div class=\"rounded-xl bg-container shadow-xs border border-alpha-black-25 p-4\">\
         <h4 class=\"text-secondary text-sm\">{}</h4>\
         <p class=\"text-xl font-medium text-primary privacy-sensitive\">{value_html}{details}</p>\
         </div>",
        escape(title),
    )
}

/// A [`line`] marked for tests and scripts.
fn line_with_testid(testid: &str, label: &str, value: &str) -> String {
    format!(
        "<span class=\"flex items-center justify-between gap-4\" data-testid=\"{testid}\">\
         <span>{}</span>\
         <span class=\"font-medium text-primary privacy-sensitive\">{}</span></span>",
        escape(label),
        escape(value),
    )
}

/// A label and a figure on one row (Sure's `flex items-center justify-between`).
fn line(label: &str, value: &str) -> String {
    format!(
        "<span class=\"flex items-center justify-between gap-4\"><span>{}</span>\
         <span class=\"font-medium text-primary privacy-sensitive\">{}</span></span>",
        escape(label),
        escape(value),
    )
}

fn edit_link(card: &Card, variant: &str) -> Html {
    Link::new()
        .text(&t("credit_cards.tabs.overview.edit_card_details"))
        .href(&format!("/credit_cards/{}/edit", card.account_id))
        .variant(variant)
        .frame("modal")
        .render()
}

fn money(amount: Decimal, card: &Card) -> String {
    money_in(amount, &card.currency)
}

fn money_in(amount: Decimal, currency: &str) -> String {
    Money::new(amount, currency).format()
}

/// Sure's `number_to_percentage(value, precision:)`.
fn percentage(value: Decimal, precision: u32) -> String {
    format!("{:.*}%", precision as usize, value.round_dp(precision))
}

/// `number_to_percentage(value, precision:, strip_insignificant_zeros: true)`: no trailing zeros.
fn percentage_stripped(value: Decimal, precision: u32) -> String {
    format!("{}%", value.round_dp(precision).normalize())
}

fn long_date(date: NaiveDate) -> String {
    format_date(date, "long", None)
}

fn due_on(date: NaiveDate, days: i64) -> String {
    t_with(
        "credit_cards.tabs.overview.due_on_days",
        &[("date", &long_date(date)), ("count", &days)],
    )
}

fn due_overdue(date: NaiveDate, days: i64) -> String {
    t_with(
        "credit_cards.tabs.overview.due_overdue_days",
        &[("date", &long_date(date)), ("count", &days)],
    )
}

fn closes_on(date: NaiveDate, days: i64) -> String {
    t_with(
        "credit_cards.tabs.overview.closes_on_days",
        &[("date", &long_date(date)), ("count", &days)],
    )
}
