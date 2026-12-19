//! Helpers for the historical balances tests: an investment account in the empty family, a linked
//! IBKR item and account, seeded `balances` rows, and securities with trade entries.

use chrono::{NaiveDate, NaiveDateTime};
use feat_ibkr::models::IbkrAccount;
use kernel::db::Db;
use kernel::models::Account;
use provider_core::encrypted::{DeterministicText, RandomText};
use rust_decimal::Decimal;
use serde_json::Value;
use uuid::Uuid;

use crate::common::{insert_ibkr_account, now};
use kernel::test_support::identify;

/// The `families(:empty)` account of the fixtures: a brokerage investment account in `currency`.
pub async fn create_investment_account(db: &Db, name: &str, currency: &str) -> Uuid {
    let now = now();
    let accountable_id: Uuid = sqlx::query_scalar(
        "INSERT INTO investments (subtype, created_at, updated_at) VALUES ('brokerage', $1, $1) RETURNING id",
    )
    .bind(now)
    .fetch_one(db)
    .await
    .expect("investment inserted");
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency, balance, \
           cash_balance, status, created_at, updated_at) \
         VALUES ($1, $2, 'Investment', $3, $4, 0, 0, 'active', $5, $5) RETURNING id",
    )
    .bind(identify("empty"))
    .bind(name)
    .bind(accountable_id)
    .bind(currency)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("account inserted")
}

/// `@family.ibkr_items.create!(name: "IBKR", query_id: "QUERY123", token: "TOKEN123")` plus its
/// `ibkr_accounts.create!(name: "Main", ibkr_account_id: "U1234567", currency: "CHF", ...)`, with the
/// equity summary `payload`. Returns the IBKR account row.
pub async fn create_ibkr_account(db: &Db, currency: &str, payload: Value) -> IbkrAccount {
    let now = now();
    let item_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ibkr_items (family_id, name, status, query_id, token, pending_account_setup, \
           created_at, updated_at) \
         VALUES ($1, 'IBKR', 'good', $2, $3, false, $4, $4) RETURNING id",
    )
    .bind(identify("empty"))
    .bind(DeterministicText::new("QUERY123"))
    .bind(RandomText::new("TOKEN123"))
    .bind(now)
    .fetch_one(db)
    .await
    .expect("ibkr item inserted");
    let id = insert_ibkr_account(db, item_id, Some("U1234567"), "Main", currency).await;
    set_equity_payload(db, id, payload).await;
    load_ibkr_account(db, id).await
}

/// `@ibkr_account.update!(raw_equity_summary_payload: payload)` and the other attributes
/// `update!` sets in the tests, then reload.
pub async fn update_ibkr_account(
    db: &Db,
    id: Uuid,
    currency: Option<&str>,
    payload: Value,
) -> IbkrAccount {
    if let Some(currency) = currency {
        sqlx::query("UPDATE ibkr_accounts SET currency = $2 WHERE id = $1")
            .bind(id)
            .bind(currency)
            .execute(db)
            .await
            .expect("currency updated");
    }
    set_equity_payload(db, id, payload).await;
    load_ibkr_account(db, id).await
}

async fn set_equity_payload(db: &Db, id: Uuid, payload: Value) {
    sqlx::query("UPDATE ibkr_accounts SET raw_equity_summary_payload = $2 WHERE id = $1")
        .bind(id)
        .bind(payload)
        .execute(db)
        .await
        .expect("payload updated");
}

pub async fn load_ibkr_account(db: &Db, id: Uuid) -> IbkrAccount {
    sqlx::query_as("SELECT * FROM ibkr_accounts WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("ibkr account loaded")
}

pub async fn load_account(db: &Db, id: Uuid) -> Account {
    sqlx::query_as("SELECT * FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("account loaded")
}

/// `Balance` seeded as the materialiser would have left it: `start_non_cash_balance` is the rest.
pub async fn seed_balance(
    db: &Db,
    account_id: Uuid,
    date: NaiveDate,
    balance: Decimal,
    cash: Decimal,
    currency: &str,
) {
    let now = now();
    sqlx::query(
        "INSERT INTO balances (account_id, date, currency, balance, cash_balance, start_cash_balance, \
           start_non_cash_balance, cash_inflows, cash_outflows, non_cash_inflows, non_cash_outflows, \
           cash_adjustments, non_cash_adjustments, net_market_flows, flows_factor, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $5, $6, 0, 0, 0, 0, 0, 0, 0, 1, $7, $7)",
    )
    .bind(account_id)
    .bind(date)
    .bind(currency)
    .bind(balance)
    .bind(cash)
    .bind(balance - cash)
    .bind(now)
    .execute(db)
    .await
    .expect("balance seeded");
}

/// The balance row of a day, with its generated columns: `(end_balance, end_cash_balance,
/// end_non_cash_balance, net_market_flows)`.
pub async fn balance_on(
    db: &Db,
    account_id: Uuid,
    date: NaiveDate,
    currency: &str,
) -> Option<(Option<Decimal>, Option<Decimal>, Option<Decimal>, Decimal)> {
    sqlx::query_as(
        "SELECT end_balance, end_cash_balance, end_non_cash_balance, net_market_flows FROM balances \
         WHERE account_id = $1 AND date = $2 AND currency = $3",
    )
    .bind(account_id)
    .bind(date)
    .bind(currency)
    .fetch_optional(db)
    .await
    .expect("balance read")
}

pub async fn entry_count(db: &Db, account_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM entries WHERE account_id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .expect("entries counted")
}

/// `Security.create!(ticker:, name:)`.
pub async fn create_security(db: &Db, ticker: &str, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO securities (ticker, name, created_at, updated_at) VALUES ($1, $2, now(), now()) RETURNING id",
    )
    .bind(ticker)
    .bind(name)
    .fetch_one(db)
    .await
    .expect("security inserted")
}

/// `@account.entries.create!(name:, date:, amount:, currency:, entryable: Trade.new(security:, qty:,
/// price:, currency:, extra:))`. `extra` carries the trade's `exchange_rate`, when it has one.
#[allow(clippy::too_many_arguments)]
pub async fn create_trade_entry(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    name: &str,
    date: NaiveDate,
    amount: Decimal,
    currency: &str,
    qty: Decimal,
    extra: Value,
) {
    let now: NaiveDateTime = now();
    let trade_id: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, currency, extra, created_at, updated_at) \
         VALUES ($1, $2, 1.5, $3, $4, $5, $5) RETURNING id",
    )
    .bind(security_id)
    .bind(qty)
    .bind(currency)
    .bind(extra)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("trade inserted");
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'Trade', $6, $7, $7)",
    )
    .bind(account_id)
    .bind(name)
    .bind(date)
    .bind(amount)
    .bind(currency)
    .bind(trade_id)
    .bind(now)
    .execute(db)
    .await
    .expect("entry inserted");
}

pub fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

pub fn dec(text: &str) -> Decimal {
    text.parse().expect("decimal")
}
