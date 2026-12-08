//! The account page's activity tab (Sure's account activity list): the account's transactions and
//! balance updates, newest first. It is registered with the account-tab hook, so feat-accounts shows
//! it on the account page without knowing about it.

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
    date: String,
    name: String,
    amount: String,
    /// Where a transaction's name links to; empty for a balance update.
    href: String,
}

#[derive(Template)]
#[template(path = "activity/account.html")]
struct ActivityView {
    rows: Vec<Row>,
    empty_label: String,
}

async fn render(state: AppState, context: AccountContext) -> anyhow::Result<String> {
    let entries: Vec<(Uuid, NaiveDate, String, Decimal, String, String)> = sqlx::query_as(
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

    let rows = entries
        .into_iter()
        .map(|(id, date, name, amount, currency, kind)| {
            // A transaction shows the way the index does: money out is negative. A balance update
            // shows the balance itself.
            let (shown, href) = if kind == "Transaction" {
                (-amount, format!("/transactions/{id}"))
            } else {
                (amount, String::new())
            };
            Row {
                date: date.to_string(),
                name,
                amount: amount_text(shown, Some(currency.as_str())),
                href,
            }
        })
        .collect();

    let view = ActivityView {
        rows,
        empty_label: t("entries.empty.title"),
    };
    Ok(view.render()?)
}
