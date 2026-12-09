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

use crate::credit_card_statement::{self as statement, Card, Status, Summary};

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
    let Some(summary) = statement::summary(&state.db, &card, today).await? else {
        return Ok(no_cycle(&card));
    };
    Ok(overview(&card, &summary, today).0)
}

fn overview(card: &Card, summary: &Summary, today: NaiveDate) -> Html {
    let due_for_last_balance =
        summary.due_date.is_some() && summary.due_date == summary.last_due_date;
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
        grid.push_str(&apr_card(card, summary));
    }

    let mut out = format!(
        "<div class=\"@container\"><div class=\"{grid_class}\" data-testid=\"credit-card-summary-grid\">{grid}</div></div>"
    );

    // The minimum payment earns its place here only as this comparison.
    let above_minimum = match (summary.balance, card.minimum_payment) {
        (Some(balance), Some(minimum)) if balance > minimum => Some((balance, minimum)),
        _ => None,
    };
    if let Some((balance, minimum)) = above_minimum {
        let text = t_with(
            "credit_cards.tabs.overview.above_minimum",
            &[
                ("balance", &money(balance, card)),
                ("minimum", &money(minimum, card)),
            ],
        );
        out.push_str(&alert("warning", &text));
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

/// The bill: what is still owed on the closed statement, after payments since it closed.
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
    summary_card(
        &t("credit_cards.tabs.overview.statement_balance"),
        &summary.remaining.map_or_else(
            || t("credit_cards.tabs.overview.unknown"),
            |amount| money(amount, card),
        ),
        &format!("<span class=\"mt-2 block space-y-1 text-sm text-secondary\">{body}</span>"),
    )
}

/// What has been charged or adjusted since the statement closed, and the due and closing dates
/// that come next. A credit reads as a credit, so it does not quote a due date.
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

/// The APR, the monthly rate, the interest it costs in a month, and the balance it carries.
fn apr_card(card: &Card, summary: &Summary) -> String {
    let apr = card.apr.map(percentage).unwrap_or_default();
    let monthly = summary.monthly_rate.map(percentage).unwrap_or_default();
    let interest = summary.estimated_interest.map_or_else(
        || t("credit_cards.tabs.overview.unknown"),
        |amount| {
            t_with(
                "credit_cards.tabs.overview.per_month",
                &[("amount", &money(amount, card))],
            )
        },
    );
    let carried = summary.remaining.map_or_else(
        || t("credit_cards.tabs.overview.unknown"),
        |amount| money(amount, card),
    );
    let body = format!(
        "<span class=\"mt-2 block space-y-1 text-sm text-secondary\">{}{}{}</span>",
        line(
            &t("credit_cards.tabs.overview.monthly_rate_label"),
            &monthly
        ),
        line(
            &t("credit_cards.tabs.overview.estimated_interest_label"),
            &interest
        ),
        line(
            &t("credit_cards.tabs.overview.balance_carried_label"),
            &carried
        ),
    );
    let card_html = summary_card(
        &t("credit_cards.tabs.overview.annual_percentage_rate"),
        &apr,
        &body,
    );
    format!("<div class=\"col-span-full @3xl:col-span-1\">{card_html}</div>")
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
    format!(
        "<div class=\"rounded-xl bg-container shadow-xs border border-alpha-black-25 p-4\">\
         <h4 class=\"text-secondary text-sm\">{}</h4>\
         <p class=\"text-xl font-medium text-primary privacy-sensitive\">{}{details}</p>\
         </div>",
        escape(title),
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

/// Sure's `number_to_percentage(value, precision: 3)`.
fn percentage(value: Decimal) -> String {
    format!("{:.3}%", value.round_dp(3))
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
