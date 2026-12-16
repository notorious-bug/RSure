//! `Holding::TradeCalculatorHelpers`: a trade's price and fee in the account's currency, and the
//! manual lot costs the user set.

use std::collections::HashMap;

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::Trade;
use kernel::money::Money;
use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

use super::portfolio_cache::{AccountCtx, RateBook};

const ZERO: Decimal = Decimal::ZERO;

/// `Trade::INTERNAL_MOVEMENT_LABELS`: the labels that mean the asset went somewhere else the user
/// owns rather than being bought or sold.
pub const INTERNAL_MOVEMENT_LABELS: [&str; 3] = ["Transfer", "Sweep In", "Sweep Out"];

/// `Trade#internal_movement?`.
pub fn internal_movement(label: Option<&str>) -> bool {
    label.is_some_and(|label| INTERNAL_MOVEMENT_LABELS.contains(&label))
}

/// `Trade#exchange_rate`: the rate the trade carries in `extra`. A stored value that is not a
/// number is returned as zero, which no conversion accepts.
pub fn trade_exchange_rate(trade: &Trade) -> Option<Decimal> {
    match trade.extra.get("exchange_rate")? {
        serde_json::Value::Null => None,
        serde_json::Value::Number(number) => Some(number.to_string().parse().unwrap_or(ZERO)),
        serde_json::Value::String(text) => Some(text.trim().parse().unwrap_or(ZERO)),
        _ => Some(ZERO),
    }
}

/// `convert_to_account_currency`: `amount` in the trade's currency, at the trade's own rate when
/// it carries one, else the rate of its day. None when no rate converts it.
pub fn convert_to_account_currency(
    account: &AccountCtx,
    rates: &RateBook,
    amount: Decimal,
    trade: &Trade,
    date: NaiveDate,
) -> Option<Decimal> {
    let currency = trade.currency.as_deref().unwrap_or_default();
    let money = Money::new(amount, currency);
    rates
        .exchange(money, &account.currency, date, trade_exchange_rate(trade))
        .ok()
        .map(|converted| converted.amount())
}

/// `converted_trade_price`.
pub fn converted_trade_price(
    account: &AccountCtx,
    rates: &RateBook,
    trade: &Trade,
    date: NaiveDate,
) -> Option<Decimal> {
    convert_to_account_currency(account, rates, trade.price?, trade, date)
}

/// `converted_trade_fee`. A zero fee needs no rate and stays zero.
pub fn converted_trade_fee(
    account: &AccountCtx,
    rates: &RateBook,
    trade: &Trade,
    date: NaiveDate,
) -> Option<Decimal> {
    let fee = trade.fee;
    if fee.is_zero() {
        return Some(fee);
    }
    convert_to_account_currency(account, rates, fee, trade, date)
}

/// `effective_trade_price`: an acquisition's price per unit with its fee spread over the units,
/// since the fee is part of what the position cost. A disposal's price is returned unchanged.
pub fn effective_trade_price(
    account: &AccountCtx,
    rates: &RateBook,
    trade: &Trade,
    date: NaiveDate,
) -> Option<Decimal> {
    let price = converted_trade_price(account, rates, trade, date);
    let Some(qty) = trade.qty.filter(|qty| *qty > ZERO) else {
        return price;
    };
    let fee = converted_trade_fee(account, rates, trade, date);
    let (price, fee) = (price?, fee?);
    if fee.is_zero() {
        return Some(price);
    }
    Some(price + fee / qty)
}

/// The manual total cost of each derived lot, keyed by the entry that opened it.
pub type ManualLotCosts = HashMap<Uuid, Decimal>;

/// `manual_lot_costs`: keyed by the acquiring entry, which is unique in the account. Not scoped to
/// the run's securities: a trade can move to another security before its lot does.
pub async fn load_manual_lot_costs(db: &Db, account_id: Uuid) -> sqlx::Result<ManualLotCosts> {
    load_manual_lot_costs_in(&mut *db.acquire().await?, account_id).await
}

/// [`load_manual_lot_costs`] on the caller's connection, inside its transaction.
pub async fn load_manual_lot_costs_in(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> sqlx::Result<ManualLotCosts> {
    let rows: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT source_entry_id, manual_total_cost FROM holding_lots \
         WHERE account_id = $1 AND source_entry_id IS NOT NULL AND manual_total_cost IS NOT NULL",
    )
    .bind(account_id)
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().collect())
}

/// `manual_unit_cost`: the cost per unit the user set for the lot an acquisition opened, the
/// parcel's total over the units the trade brought in. None where the lot has none.
pub fn manual_unit_cost(
    manual_lot_costs: &ManualLotCosts,
    entry_id: Uuid,
    trade: &Trade,
) -> Option<Decimal> {
    let qty = trade.qty.filter(|qty| *qty > ZERO)?;
    let total = manual_lot_costs.get(&entry_id)?;
    Some(total / qty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_movement_labels_match_sure() {
        assert!(internal_movement(Some("Transfer")));
        assert!(internal_movement(Some("Sweep In")));
        assert!(internal_movement(Some("Sweep Out")));
        assert!(!internal_movement(Some("Exchange")));
        assert!(!internal_movement(None));
    }
}
