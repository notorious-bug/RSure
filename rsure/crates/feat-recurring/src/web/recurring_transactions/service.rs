//! The reads the recurring-transactions pages share: the family's series with their display names
//! and cadence labels, and the merchants behind them. Every query carries `family_id`.

use std::collections::HashMap;

use kernel::db::Db;
use kernel::models::{RecurrenceRule, RecurringTransaction};
use kernel::money::Money;
use uuid::Uuid;

use crate::engine::frequency_preset::{Cadence, label};
use crate::engine::series;

/// A series as the pages list it: the row, what it is called, its cadence and its amount as text.
#[derive(Debug, Clone)]
pub struct SeriesView {
    pub row: RecurringTransaction,
    /// `display_name`: the typed name, else the merchant's.
    pub display_name: String,
    /// `frequency_label`, in the request's locale.
    pub frequency: String,
    /// `format_money(amount_money.abs)`.
    pub amount_text: String,
}

/// Every merchant of the family, id to name (`merchant.name` behind a series' display name).
pub async fn merchant_names(db: &Db, family_id: Uuid) -> sqlx::Result<HashMap<Uuid, String>> {
    let rows: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, name FROM merchants WHERE family_id = $1")
            .bind(family_id)
            .fetch_all(db)
            .await?;
    Ok(rows.into_iter().collect())
}

/// The family's series, each with its display name, cadence label and amount text, in the order
/// the rows come back (callers sort).
pub async fn series_views(
    db: &Db,
    family_id: Uuid,
    locale: &str,
) -> sqlx::Result<Vec<SeriesView>> {
    let rows = series::scopes::for_family(db, family_id).await?;
    let merchants = merchant_names(db, family_id).await?;
    let rules: Vec<RecurrenceRule> = sqlx::query_as(
        "SELECT r.* FROM recurrence_rules r \
         JOIN recurring_transactions t ON t.id = r.recurring_transaction_id \
         WHERE t.family_id = $1 ORDER BY r.position",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            let merchant = row.merchant_id.and_then(|id| merchants.get(&id)).map(String::as_str);
            let display_name = series::display_name(&row, merchant).unwrap_or_default().to_string();
            let own_rules: Vec<RecurrenceRule> = rules
                .iter()
                .filter(|rule| rule.recurring_transaction_id == row.id)
                .cloned()
                .collect();
            let frequency = label(&Cadence::from_row(&row, &own_rules), locale);
            let amount_text = super::helper::money_text(&Money::new(row.amount.abs(), &row.currency));
            SeriesView {
                row,
                display_name,
                frequency,
                amount_text,
            }
        })
        .collect())
}
