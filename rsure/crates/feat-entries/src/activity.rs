//! The account page's activity tab (Sure's account activity list): the account's transactions and
//! balance updates, newest first, paged, and grouped by day. Each day shows its end-of-day balance:
//! the materialized `balances` row, or a projection for a future date that has none. It is
//! registered with the account-tab hook, so feat-accounts shows it on the account page without
//! knowing about it.

use std::collections::HashMap;

use askama::Template;
use chrono::{DateTime, NaiveDate, Utc};
use kernel::AppState;
use kernel::hooks::{AccountContext, AccountTab, Hooks};
use kernel::models::AccountableType;
use rust_decimal::Decimal;
use ui::html::Html;
use ui::i18n::t;
use ui::pagination::{Pagination, Pagy};
use uuid::Uuid;

use crate::index::{amount_text, paging};

pub fn register(hooks: &mut Hooks) {
    hooks.add_account_tab(
        AccountableType::ALL,
        AccountTab::new("activity", "accounts.show.tabs.activity", 0, render),
    );
}

/// Sure's `Account#balance_type` of `:non_cash`: their feed has no scheduled-flow projection, and
/// a linked one does not hide their balance updates.
const NON_CASH_TYPES: [&str; 5] = [
    "Property",
    "Vehicle",
    "OtherAsset",
    "Loan",
    "OtherLiability",
];

/// Liabilities owe more as their balance grows, so a scheduled charge adds to it.
const LIABILITY_TYPES: [&str; 3] = ["CreditCard", "Loan", "OtherLiability"];

struct Row {
    name: String,
    amount: String,
    /// Where the name links to; a balance update links to its valuation page.
    href: String,
}

/// One day of the feed, as Sure's `entry_group`: the long date, the number of entries, the day's
/// total per currency with the sign the user reads, and the end-of-day balance.
struct Day {
    date: String,
    count: usize,
    totals: Vec<String>,
    balance: String,
    projected: bool,
    rows: Vec<Row>,
}

/// The link that shows or hides a linked account's balance updates.
struct Toggle {
    href: String,
    label: String,
}

#[derive(Template)]
#[template(path = "activity/account.html")]
struct ActivityView {
    days: Vec<Day>,
    empty_label: String,
    projected_label: String,
    toggle: Option<Toggle>,
    pagination: Html,
}

/// `id, date, name, amount, currency, entryable_type, transaction kind`.
type Entry = (
    Uuid,
    NaiveDate,
    String,
    Decimal,
    String,
    String,
    Option<String>,
);

/// Sure's `Transaction::TRANSFER_KINDS`: left out of a day's totals, as Sure's calculate_total does.
const TRANSFER_KINDS: [&str; 4] = [
    "funds_movement",
    "cc_payment",
    "loan_payment",
    "investment_contribution",
];

/// The account fields the feed reads: its type, currency, current balance, and whether a bank
/// link (or a provider row) makes it synced.
type AccountRow = (String, String, Option<Decimal>, bool);

async fn render(state: AppState, context: AccountContext) -> anyhow::Result<String> {
    render_at(state, context, Utc::now()).await
}

/// The activity tab with the clock given: "today" is the family's local date at `now`, as WS-12's
/// schedule uses it, so a projection starts after the family's today rather than UTC's.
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

    let Some((accountable_type, currency, balance, linked)): Option<AccountRow> = sqlx::query_as(
        "SELECT a.accountable_type, a.currency, a.balance, \
           (a.plaid_account_id IS NOT NULL OR a.simplefin_account_id IS NOT NULL \
            OR EXISTS (SELECT 1 FROM account_providers ap WHERE ap.account_id = a.id)) \
         FROM accounts a WHERE a.id = $1 AND a.family_id = $2",
    )
    .bind(context.account_id)
    .bind(context.family_id)
    .fetch_optional(&state.db)
    .await?
    else {
        return Ok(String::new());
    };

    // Sure's Account#hides_balance_updates_by_default? and show_balance_updates?: a linked
    // account that is not non-cash hides its reconciliation balance updates, unless the view asks
    // for them. The user's preference is not in the hook context, so it does not apply here.
    let non_cash = NON_CASH_TYPES.contains(&accountable_type.as_str());
    let hides_by_default = linked && !non_cash;
    let show_balance_updates = query_value(&context.query, "q[balance_updates]") == Some("show");
    let hide_balance_updates = hides_by_default && !show_balance_updates;

    let (page, per_page) = paging(&context.query);
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entries e JOIN accounts a ON a.id = e.account_id \
         WHERE a.family_id = $1 AND e.account_id = $2 \
           AND e.entryable_type IN ('Transaction', 'Valuation') \
           AND NOT ($3 AND e.entryable_type = 'Valuation' AND EXISTS \
             (SELECT 1 FROM valuations v WHERE v.id = e.entryable_id AND v.kind = 'reconciliation'))",
    )
    .bind(context.family_id)
    .bind(context.account_id)
    .bind(hide_balance_updates)
    .fetch_one(&state.db)
    .await?;

    let entries: Vec<Entry> = sqlx::query_as(
        "SELECT e.id, e.date, e.name, e.amount, e.currency, e.entryable_type, t.kind \
         FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         LEFT JOIN transactions t ON t.id = e.entryable_id AND e.entryable_type = 'Transaction' \
         WHERE a.family_id = $1 AND e.account_id = $2 \
           AND e.entryable_type IN ('Transaction', 'Valuation') \
           AND NOT ($3 AND e.entryable_type = 'Valuation' AND EXISTS \
             (SELECT 1 FROM valuations v WHERE v.id = e.entryable_id AND v.kind = 'reconciliation')) \
         ORDER BY e.date DESC, e.created_at DESC, e.id DESC \
         LIMIT $4 OFFSET $5",
    )
    .bind(context.family_id)
    .bind(context.account_id)
    .bind(hide_balance_updates)
    .bind(i64::from(per_page))
    .bind((i64::from(page) - 1) * i64::from(per_page))
    .fetch_all(&state.db)
    .await?;

    // The materialized end-of-day balances of the days on this page, in the account's currency.
    let dates: Vec<NaiveDate> = entries.iter().map(|entry| entry.1).collect();
    let balances: HashMap<NaiveDate, Decimal> = sqlx::query_as::<_, (NaiveDate, Decimal)>(
        "SELECT date, end_balance FROM balances \
         WHERE account_id = $1 AND currency = $2 AND date = ANY($3)",
    )
    .bind(context.account_id)
    .bind(&currency)
    .bind(&dates)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .collect();

    // A future date with no balance row is projected: today's balance plus the scheduled entries
    // through that date. Sure's ActivityFeedData#projected_balance_money_for.
    let liability = LIABILITY_TYPES.contains(&accountable_type.as_str());
    let flows: Vec<(NaiveDate, Decimal)> = if non_cash && !liability {
        Vec::new()
    } else {
        scheduled_flows(&state, context.account_id, &currency, today, liability).await?
    };
    let current = balance.unwrap_or(Decimal::ZERO);

    let mut days: Vec<(NaiveDate, Vec<Entry>)> = Vec::new();
    for entry in entries {
        match days.last_mut() {
            Some((date, group)) if *date == entry.1 => group.push(entry),
            _ => days.push((entry.1, vec![entry])),
        }
    }

    let days = days
        .into_iter()
        .map(|(date, group)| {
            let row_balance = balances.get(&date).copied();
            let projected = if row_balance.is_none() && date > today {
                let through: Decimal = flows
                    .iter()
                    .filter(|(flow_date, _)| *flow_date <= date)
                    .map(|(_, amount)| amount)
                    .sum();
                Some(current + through)
            } else {
                None
            };
            let shown = row_balance.or(projected).unwrap_or(Decimal::ZERO);
            day(
                date,
                group,
                amount_text(shown, Some(currency.as_str())),
                projected.is_some(),
            )
        })
        .collect();

    let mut pagination = Pagination::new(Pagy::new(total as u64, page, per_page))
        .path(&format!("/accounts/{}", context.account_id))
        .param("tab", "activity");
    for (key, value) in context
        .query
        .iter()
        .filter(|(key, _)| key != "page" && key != "tab")
    {
        pagination = pagination.param(key, value);
    }

    let toggle = hides_by_default.then(|| {
        let href = if show_balance_updates {
            format!("/accounts/{}?tab=activity", context.account_id)
        } else {
            format!(
                "/accounts/{}?tab=activity&q%5Bbalance_updates%5D=show",
                context.account_id
            )
        };
        Toggle {
            href,
            label: t("transactions.searches.filters.balance_updates"),
        }
    });

    let view = ActivityView {
        days,
        empty_label: t("entries.empty.title"),
        projected_label: t("UI.account.activity_date.projected"),
        toggle,
        pagination: pagination.render(),
    };
    Ok(view.render()?)
}

/// The last value of a query key, as the page reads it.
fn query_value<'a>(query: &'a [(String, String)], key: &str) -> Option<&'a str> {
    query
        .iter()
        .rev()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

/// The account's scheduled transactions (future-dated), with the sign they have on the balance:
/// an outflow lowers an asset and raises a liability.
async fn scheduled_flows(
    state: &AppState,
    account_id: Uuid,
    currency: &str,
    today: NaiveDate,
    liability: bool,
) -> anyhow::Result<Vec<(NaiveDate, Decimal)>> {
    let rows: Vec<(NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT e.date, e.amount FROM entries e \
         WHERE e.account_id = $1 AND e.entryable_type = 'Transaction' \
           AND e.date > $2 AND e.currency = $3 \
         ORDER BY e.date",
    )
    .bind(account_id)
    .bind(today)
    .bind(currency)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(date, amount)| (date, if liability { amount } else { -amount }))
        .collect())
}

/// Builds one day. Sure's `totals_by_currency(negate: true)`: each currency's sum of the stored
/// amounts, negated, so money out reads negative.
fn day(date: NaiveDate, group: Vec<Entry>, balance: String, projected: bool) -> Day {
    // Sure's totals_by_currency: one group per currency in the order it first appears, each keeping
    // its currency even when every entry in it is a transfer.
    let mut totals: Vec<(String, Decimal)> = Vec::new();
    let mut rows = Vec::with_capacity(group.len());
    for (id, _, name, amount, currency, entryable, kind) in group.iter() {
        let index = match totals.iter().position(|(code, _)| code == currency) {
            Some(index) => index,
            None => {
                totals.push((currency.clone(), Decimal::ZERO));
                totals.len() - 1
            }
        };
        let transfer = kind
            .as_deref()
            .is_some_and(|kind| TRANSFER_KINDS.contains(&kind));
        if !transfer {
            totals[index].1 -= amount;
        }
        let kind = entryable.as_str();
        // A transaction shows the way the index does: money out is negative. A balance update
        // shows the balance itself.
        let (shown, href) = if kind == "Transaction" {
            (-amount, format!("/transactions/{id}"))
        } else {
            (*amount, format!("/valuations/{id}"))
        };
        rows.push(Row {
            name: name.clone(),
            amount: amount_text(shown, Some(currency.as_str())),
            href,
        });
    }
    Day {
        date: kernel::i18n::l_date(date, &t("date.formats.long")),
        count: group.len(),
        totals: totals
            .into_iter()
            .map(|(currency, total)| amount_text(total, Some(currency.as_str())))
            .collect(),
        balance,
        projected,
        rows,
    }
}
