//! Port of `test/support/portfolio_flow_test_helper.rb`: builders for the entry shapes providers
//! write into investment accounts, so classifier and statement tests see real storage shapes. Each
//! builder names the provider whose shape it reproduces. Returns entry ids.
#![allow(dead_code)]

use chrono::NaiveDate;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::portfolio_data::{LinkedTransfer, TradeSpec};
use crate::support::*;

/// `create_portfolio_security`.
pub async fn security(w: &World) -> Uuid {
    w.security().await
}

/// `Trade::CreateForm` buys and sells and provider trades: `create_portfolio_trade`.
pub async fn portfolio_trade(w: &World, spec: TradeSpec) -> Uuid {
    w.trade(spec).await
}

/// `Trade::CreateForm#create_income_trade`: quantity 0, price 0, a negative amount.
pub async fn income_trade(
    w: &World,
    account: Uuid,
    label: &'static str,
    amount: Decimal,
    security: Uuid,
    date: NaiveDate,
) -> Uuid {
    let trade_id: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, fee, currency, investment_activity_label, extra, created_at, updated_at) \
         VALUES ($1, 0, 0, 0, $2, $3, '{}', now(), now()) RETURNING id",
    )
    .bind(security)
    .bind(w.currency_of(account).await)
    .bind(label)
    .fetch_one(&*w.db)
    .await
    .unwrap();
    w.insert_entry(account, date, -amount.abs(), false, "Trade", trade_id)
        .await
}

/// Trading212 / IBKR / Questrade: a transaction with the label and the security id in `extra`.
/// Negative amount is cash in.
#[derive(Debug, Clone, Copy)]
pub enum ExtraShape {
    Flat,
    Nested,
    None,
}

pub async fn income_transaction(
    w: &World,
    account: Uuid,
    label: &'static str,
    amount: &str,
    security: Uuid,
    shape: ExtraShape,
) -> Uuid {
    let extra = match shape {
        ExtraShape::Flat => serde_json::json!({ "security_id": security }),
        ExtraShape::Nested => serde_json::json!({ "security": { "id": security } }),
        ExtraShape::None => serde_json::json!({}),
    };
    let magnitude = dec(amount).abs();
    w.transaction(
        txn(account, 0)
            .amount(&format!("-{magnitude}"))
            .label(label)
            .extra(extra),
    )
    .await
}

/// `PlaidAccount::Investments::TransactionsProcessor`: a dividend through the trade path, quantity 0,
/// so the amount is 0.
pub async fn plaid_dividend_trade(w: &World, account: Uuid, security: Uuid, price: &str) -> Uuid {
    let trade_id: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, fee, currency, investment_activity_label, extra, created_at, updated_at) \
         VALUES ($1, 0, $2, 0, $3, 'Dividend', '{}', now(), now()) RETURNING id",
    )
    .bind(security)
    .bind(dec(price))
    .bind(w.currency_of(account).await)
    .fetch_one(&*w.db)
    .await
    .unwrap();
    w.insert_entry(account, today(), Decimal::ZERO, false, "Trade", trade_id)
        .await
}

/// `Valuation.new(kind: "reconciliation")` with its entry.
pub async fn valuation_entry(w: &World, account: Uuid, amount: &str) -> Uuid {
    let valuation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO valuations (kind, created_at, updated_at) VALUES ('reconciliation', now(), now()) RETURNING id",
    )
    .fetch_one(&*w.db)
    .await
    .unwrap();
    w.insert_entry(
        account,
        today(),
        dec(amount),
        false,
        "Valuation",
        valuation_id,
    )
    .await
}

/// A transaction with a label (or none), a kind and extra JSON.
pub async fn labelled_transaction(
    w: &World,
    account: Uuid,
    label: Option<&'static str>,
    amount: &str,
    kind: &'static str,
    extra: serde_json::Value,
) -> Uuid {
    let mut spec = txn(account, 0).amount(amount).kind(kind).extra(extra);
    if let Some(label) = label {
        spec = spec.label(label);
    }
    w.transaction(spec).await
}

/// A linked Transfer exactly as `Transfer::Creator` writes it.
pub async fn linked_transfer(
    w: &World,
    from: Uuid,
    to: Uuid,
    amount: &str,
    source_fee: Option<&str>,
) -> LinkedTransfer {
    w.linked_transfer(from, to, amount, source_fee).await
}

/// A position moved between two accounts: no Transfer row, two Transfer trades with opposite
/// quantities on the same security and date. Returns (out leg, in leg).
pub async fn security_transfer(
    w: &World,
    security: Uuid,
    from: Uuid,
    to: Uuid,
    qty: &str,
    price: &str,
    date: NaiveDate,
) -> (Uuid, Uuid) {
    let out_leg = w
        .trade(
            TradeSpec::new(from, security, &format!("-{}", dec(qty)), price)
                .label("Transfer")
                .date(date),
        )
        .await;
    let in_leg = w
        .trade(
            TradeSpec::new(to, security, qty, price)
                .label("Transfer")
                .date(date),
        )
        .await;
    // A journal moves units and no cash.
    w.set_entry_amount(out_leg, "0").await;
    w.set_entry_amount(in_leg, "0").await;
    (out_leg, in_leg)
}
