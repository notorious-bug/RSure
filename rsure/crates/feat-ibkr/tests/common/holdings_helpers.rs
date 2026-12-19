#![allow(dead_code)]

//! Helpers for the holdings and processor tests: an investment account, an IBKR item and account
//! written through the ported models, the statement's position rows and the holdings read back.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use feat_ibkr::models::IbkrAccount;
use feat_ibkr::models::account::{ensure_account_provider, upsert_from_ibkr_statement};
use feat_ibkr::models::item::{self, NewItem};
use kernel::db::Db;
use kernel::models::{Account, Holding, Security};
use provider_core::encrypted::{DeterministicText, RandomText};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::common::now;

/// `@family.accounts.create!(... accountable: Investment.new(subtype: "brokerage"))` with a zero
/// balance, as Sure's fixtures create it.
pub async fn investment_account(db: &Db, family_id: Uuid, currency: &str) -> Account {
    let now = now();
    let accountable_id: Uuid = sqlx::query_scalar(
        "INSERT INTO investments (subtype, created_at, updated_at) VALUES ('brokerage', $1, $1) \
         RETURNING id",
    )
    .bind(now)
    .fetch_one(db)
    .await
    .expect("investment inserted");

    sqlx::query_as(
        "INSERT INTO accounts (family_id, accountable_id, accountable_type, name, currency, balance, \
           cash_balance, status, created_at, updated_at) \
         VALUES ($1, $2, 'Investment', 'IBKR Brokerage', $3, 0, 0, 'active', $4, $4) RETURNING *",
    )
    .bind(family_id)
    .bind(accountable_id)
    .bind(currency)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("account inserted")
}

/// The family's IBKR item, created with the credentials of the fixtures.
pub async fn ibkr_item_id(db: &Db, family_id: Uuid) -> Uuid {
    let mut conn = db.acquire().await.expect("connection");
    item::create(
        &mut conn,
        family_id,
        NewItem {
            name: "IBKR".to_string(),
            query_id: DeterministicText::new("QUERY123"),
            token: RandomText::new("TOKEN123"),
        },
        now(),
    )
    .await
    .expect("item created")
    .id
}

/// Writes one statement account of `item_id` (`upsert_from_ibkr_statement`) and returns it.
/// Calling it again with the same account id updates the row, as a sync does.
pub async fn write_statement(db: &Db, item_id: Uuid, statement: Statement<'_>) -> IbkrAccount {
    let mut conn = db.acquire().await.expect("connection");
    let mut data = Map::new();
    data.insert("ibkr_account_id".into(), json!(statement.ibkr_account_id));
    data.insert("name".into(), json!("Main"));
    data.insert("currency".into(), json!(statement.currency));
    data.insert("current_balance".into(), json!(statement.current_balance));
    data.insert("cash_balance".into(), json!(statement.cash_balance));
    data.insert(
        "report_date".into(),
        json!(statement.report_date.map(|date| date.to_string())),
    );
    data.insert("open_positions".into(), statement.positions);
    upsert_from_ibkr_statement(&mut conn, item_id, &Value::Object(data), now())
        .await
        .expect("statement written")
}

/// The fields one statement account is written with.
pub struct Statement<'a> {
    pub ibkr_account_id: &'a str,
    pub currency: &'a str,
    pub report_date: Option<NaiveDate>,
    pub current_balance: Option<&'a str>,
    pub cash_balance: Option<&'a str>,
    pub positions: Value,
}

/// An IBKR account that is linked to `account` (`ensure_account_provider!`).
pub async fn link(db: &Db, ibkr: &IbkrAccount, account: &Account) {
    let mut conn = db.acquire().await.expect("connection");
    ensure_account_provider(&mut conn, ibkr.id, Some(account.id), now())
        .await
        .expect("linked");
}

/// The account's holdings keyed by their security's ticker, as `index_by` gives them in the tests.
pub async fn holdings_by_ticker(db: &Db, account_id: Uuid) -> BTreeMap<String, Holding> {
    let pairs: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT s.ticker, h.id FROM holdings h JOIN securities s ON s.id = h.security_id \
         WHERE h.account_id = $1",
    )
    .bind(account_id)
    .fetch_all(db)
    .await
    .expect("holdings read");

    let mut by_ticker = BTreeMap::new();
    for (ticker, id) in pairs {
        let holding: Holding = sqlx::query_as("SELECT * FROM holdings WHERE id = $1")
            .bind(id)
            .fetch_one(db)
            .await
            .expect("holding read");
        by_ticker.insert(ticker, holding);
    }
    by_ticker
}

pub async fn holdings_count(db: &Db, account_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM holdings WHERE account_id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .expect("holdings count")
}

pub async fn security_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM securities")
        .fetch_one(db)
        .await
        .expect("security count")
}

pub async fn security_by_ticker(db: &Db, ticker: &str) -> Security {
    sqlx::query_as("SELECT * FROM securities WHERE ticker = $1")
        .bind(ticker)
        .fetch_one(db)
        .await
        .expect("security read")
}

/// `Security.create!(ticker:, name:, exchange_operating_mic:, price_provider:)`.
pub async fn insert_security(
    db: &Db,
    ticker: &str,
    name: &str,
    exchange_operating_mic: Option<&str>,
    price_provider: Option<&str>,
) -> Security {
    let now = now();
    sqlx::query_as(
        "INSERT INTO securities (ticker, name, kind, offline, exchange_operating_mic, price_provider, \
           created_at, updated_at) \
         VALUES ($1, $2, 'standard', false, $3, $4, $5, $5) RETURNING *",
    )
    .bind(ticker)
    .bind(name)
    .bind(exchange_operating_mic)
    .bind(price_provider)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("security inserted")
}

/// Ruby's `Hash#merge` on a position: `changes` overrides the keys it names.
pub fn merged(base: &Value, changes: Value) -> Value {
    let mut out = base.as_object().cloned().unwrap_or_default();
    if let Value::Object(changes) = changes {
        out.extend(changes);
    }
    Value::Object(out)
}

pub fn stock_position() -> Value {
    json!({
        "asset_category": "STK",
        "conid": "265598",
        "security_id": "US0378331005",
        "security_id_type": "ISIN",
        "symbol": "AAPL",
        "description": "APPLE INC",
        "position": "10",
        "mark_price": "150.00",
        "currency": "USD",
        "fx_rate_to_base": "1",
        "cost_basis_price": "125.50",
        "report_date": "2026-05-08",
        "side": "Long"
    })
}

/// IBKR sends securityID and securityIDType through empty for both of these. Rows as reported in
/// #3946.
pub fn crypto_position() -> Value {
    json!({
        "asset_category": "CRYPTO",
        "conid": "530091182",
        "security_id": "",
        "security_id_type": "",
        "symbol": "BTC",
        "description": "BITCOIN",
        "position": "0.5",
        "mark_price": "60000.00",
        "currency": "USD",
        "fx_rate_to_base": "1",
        "cost_basis_price": "40000.00",
        "report_date": "2026-05-08",
        "side": "Long"
    })
}

pub fn metal_position() -> Value {
    json!({
        "asset_category": "CMDTY",
        "conid": "474636065",
        "security_id": "",
        "security_id_type": "",
        "symbol": "USGOLD",
        "description": "Gold (London Fix) USD/oz",
        "position": "2",
        "mark_price": "2000.00",
        "currency": "USD",
        "fx_rate_to_base": "1",
        "cost_basis_price": "1800.00",
        "report_date": "2026-05-08",
        "side": "Long"
    })
}
