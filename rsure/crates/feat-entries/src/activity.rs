//! The account page's activity tab (Sure's account activity list): the account's transactions and
//! balance updates, newest first, grouped by day. It is registered with the account-tab hook, so
//! feat-accounts shows it on the account page without knowing about it.

use std::collections::BTreeMap;

use askama::Template;
use chrono::NaiveDate;
use kernel::AppState;
use kernel::hooks::{AccountContext, AccountTab, Hooks};
use kernel::models::AccountableType;
use rust_decimal::Decimal;
use ui::i18n::t;
use uuid::Uuid;

use crate::index::amount_text;

/// The most entries the tab lists. Older history is reached through the transactions index.
const ACTIVITY_LIMIT: i64 = 100;

pub fn register(hooks: &mut Hooks) {
    hooks.add_account_tab(
        AccountableType::ALL,
        AccountTab::new("activity", "accounts.show.tabs.activity", 0, render),
    );
}

struct Row {
    name: String,
    amount: String,
    /// Where a transaction's name links to; empty for a balance update.
    href: String,
}

/// One day of the feed, as Sure's `entry_group`: the long date, the number of entries, and the
/// day's total per currency with the sign the user reads.
struct Day {
    date: String,
    count: usize,
    totals: Vec<String>,
    rows: Vec<Row>,
}

#[derive(Template)]
#[template(path = "activity/account.html")]
struct ActivityView {
    days: Vec<Day>,
    empty_label: String,
}

type Entry = (Uuid, NaiveDate, String, Decimal, String, String);

async fn render(state: AppState, context: AccountContext) -> anyhow::Result<String> {
    let entries: Vec<Entry> = sqlx::query_as(
        "SELECT e.id, e.date, e.name, e.amount, e.currency, e.entryable_type \
         FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         WHERE a.family_id = $1 AND e.account_id = $2 \
           AND e.entryable_type IN ('Transaction', 'Valuation') \
         ORDER BY e.date DESC, e.created_at DESC \
         LIMIT $3",
    )
    .bind(context.family_id)
    .bind(context.account_id)
    .bind(ACTIVITY_LIMIT)
    .fetch_all(&state.db)
    .await?;

    let mut days: Vec<(NaiveDate, Vec<Entry>)> = Vec::new();
    for entry in entries {
        match days.last_mut() {
            Some((date, group)) if *date == entry.1 => group.push(entry),
            _ => days.push((entry.1, vec![entry])),
        }
    }

    let days = days
        .into_iter()
        .map(|(date, group)| day(date, group))
        .collect();
    let view = ActivityView {
        days,
        empty_label: t("entries.empty.title"),
    };
    Ok(view.render()?)
}

/// Builds one day. Sure's `totals_by_currency(negate: true)`: each currency's sum of the stored
/// amounts, negated, so money out reads negative.
fn day(date: NaiveDate, group: Vec<Entry>) -> Day {
    let mut totals: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut rows = Vec::with_capacity(group.len());
    for (id, _, name, amount, currency, kind) in group.iter() {
        *totals.entry(currency.clone()).or_default() -= amount;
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
        rows,
    }
}
