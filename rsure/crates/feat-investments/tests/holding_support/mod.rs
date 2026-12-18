//! Shared setup for the holding tests: Sure's `setup` and `load_holdings`, the `create_holding`
//! helper, SQL writes for what Sure sets with `update!` and `update_columns`, and the query capture.

#![allow(dead_code)]
#![allow(clippy::too_many_arguments)]

use crate::common::{self, *};
use chrono::NaiveDate;
use feat_investments::holding::Holding;
use kernel::db::Db;
use kernel::models::Holding as KHolding;
use kernel::money::Money;
use kernel::test_support::TestDb;
use rust_decimal::Decimal;
use uuid::Uuid;

/// The `setup` of Sure's holding_test.rb: a USD brokerage of balance 20000 with AMZN and NVDA.
pub struct Setup {
    pub db: TestDb,
    pub family: Uuid,
    pub account: Uuid,
    /// `@amzn`: the AMZN holding dated today (15 shares at 216).
    pub amzn: Holding,
    /// `@nvda`: the NVDA holding dated today (30 shares at 124).
    pub nvda: Holding,
}

/// `setup`, then `load_holdings` (both run for every test of the file).
pub async fn setup() -> Setup {
    let db = fixture_db().await;
    let family = empty_family();
    let account = create_account(&db, family, "Test Brokerage", "USD", 20000).await;
    let (amzn, nvda) = load_holdings(&db, account).await;
    Setup {
        db,
        family,
        account,
        amzn,
        nvda,
    }
}

/// `load_holdings`: AMZN and NVDA with yesterday's and today's prices, a holding of each on both
/// days. Returns today's AMZN and NVDA holdings, as Sure's `[ amzn, nvda ]`.
pub async fn load_holdings(db: &Db, account: Uuid) -> (Holding, Holding) {
    let security1 = create_priced_security(
        db,
        "AMZN",
        &[(days_ago(1), dec("212.00")), (today(), dec("216.00"))],
    )
    .await;
    let security2 = create_priced_security(
        db,
        "NVDA",
        &[(days_ago(1), dec("128.00")), (today(), dec("124.00"))],
    )
    .await;

    holding_at_price(db, account, security1, days_ago(1), 10).await;
    let amzn = holding_at_price(db, account, security1, today(), 15).await;

    holding_at_price(db, account, security2, days_ago(1), 5).await;
    let nvda = holding_at_price(db, account, security2, today(), 30).await;

    (
        Holding::find(db, amzn).await.unwrap(),
        Holding::find(db, nvda).await.unwrap(),
    )
}

/// `create_holding(security, date, qty)`: a USD holding at the security's price on `date`.
pub async fn holding_at_price(
    db: &Db,
    account: Uuid,
    security: Uuid,
    date: NaiveDate,
    qty: i64,
) -> Uuid {
    let price: Decimal = sqlx::query_scalar(
        "SELECT price FROM security_prices WHERE security_id = $1 AND date = $2",
    )
    .bind(security)
    .bind(date)
    .fetch_one(db)
    .await
    .expect("a price on that date");
    let qty = Decimal::from(qty);
    insert_holding(
        db,
        &HoldingSpec::new(account, security, date, qty, price, qty * price, "USD"),
    )
    .await
}

/// `Security.create!(ticker:)` with `Security::Price` rows in USD, as `create_security` does.
pub async fn create_priced_security(
    db: &Db,
    ticker: &str,
    prices: &[(NaiveDate, Decimal)],
) -> Uuid {
    let security: Uuid = sqlx::query_scalar(
        "INSERT INTO securities (ticker, exchange_operating_mic, created_at, updated_at) \
         VALUES ($1, 'XNAS', now(), now()) RETURNING id",
    )
    .bind(ticker)
    .fetch_one(db)
    .await
    .unwrap();
    for (date, price) in prices {
        create_price(db, security, *date, *price, "USD").await;
    }
    security
}

/// A decimal literal from a string, for values Sure writes as `BigDecimal("...")`.
pub fn dec(text: &str) -> Decimal {
    text.parse().expect("a decimal literal")
}

/// `Money.new(amount)` in USD.
pub fn usd(amount: &str) -> Money {
    Money::new(dec(amount), "USD")
}

/// `Money.new(amount, currency)`.
pub fn money(amount: &str, currency: &str) -> Money {
    Money::new(dec(amount), currency)
}

/// `assert_in_delta expected, actual, tolerance` for an optional decimal.
#[track_caller]
pub fn assert_within(actual: Option<Decimal>, expected: Decimal, tolerance: Decimal) {
    let actual = actual.expect("a value, not nil");
    assert!(
        (actual - expected).abs() <= tolerance,
        "expected {expected} within {tolerance}, got {actual}"
    );
}

/// `Holding.find(id)`.
pub async fn find(db: &Db, id: Uuid) -> Holding {
    Holding::find(db, id).await.unwrap()
}

/// What a test sets on a holding row it creates (`@account.holdings.create!(...)`).
#[derive(Clone)]
pub struct HoldingSpec {
    pub account: Uuid,
    pub security: Uuid,
    pub date: NaiveDate,
    pub qty: Decimal,
    pub price: Decimal,
    pub amount: Decimal,
    pub currency: String,
    pub cost_basis: Option<Decimal>,
    pub cost_basis_source: Option<String>,
    pub cost_basis_locked: bool,
    pub cost_basis_carried: bool,
    pub account_provider: Option<Uuid>,
}

impl HoldingSpec {
    pub fn new(
        account: Uuid,
        security: Uuid,
        date: NaiveDate,
        qty: Decimal,
        price: Decimal,
        amount: Decimal,
        currency: &str,
    ) -> HoldingSpec {
        HoldingSpec {
            account,
            security,
            date,
            qty,
            price,
            amount,
            currency: currency.to_string(),
            cost_basis: None,
            cost_basis_source: None,
            cost_basis_locked: false,
            cost_basis_carried: false,
            account_provider: None,
        }
    }

    pub fn cost_basis(mut self, cost_basis: Decimal, source: &str) -> HoldingSpec {
        self.cost_basis = Some(cost_basis);
        self.cost_basis_source = Some(source.to_string());
        self
    }

    pub fn locked(mut self) -> HoldingSpec {
        self.cost_basis_locked = true;
        self
    }

    /// A lock carried onto this row from an earlier one (`cost_basis_carried: true`).
    pub fn carried(mut self) -> HoldingSpec {
        self.cost_basis_locked = true;
        self.cost_basis_carried = true;
        self
    }
}

/// `account.holdings.create!(...)`.
pub async fn insert_holding(db: &Db, spec: &HoldingSpec) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           cost_basis, cost_basis_source, cost_basis_locked, account_provider_id, cost_basis_carried, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, now(), now()) RETURNING id",
    )
    .bind(spec.account)
    .bind(spec.security)
    .bind(spec.date)
    .bind(spec.qty)
    .bind(spec.price)
    .bind(spec.amount)
    .bind(&spec.currency)
    .bind(spec.cost_basis)
    .bind(&spec.cost_basis_source)
    .bind(spec.cost_basis_locked)
    .bind(spec.account_provider)
    .bind(spec.cost_basis_carried)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `account.update!(balance:, cash_balance:)`.
pub async fn set_account_balances(db: &Db, account: Uuid, balance: Decimal, cash: Decimal) {
    sqlx::query("UPDATE accounts SET balance = $2, cash_balance = $3 WHERE id = $1")
        .bind(account)
        .bind(balance)
        .bind(cash)
        .execute(db)
        .await
        .unwrap();
}

/// `holding.update_columns(cost_basis:, cost_basis_source:)` and the other columns a test sets
/// without callbacks: written straight to the row.
pub async fn set_holding_columns(
    db: &Db,
    id: Uuid,
    qty: Option<Decimal>,
    amount: Option<Decimal>,
    price: Option<Decimal>,
    cost_basis: Option<Option<Decimal>>,
) {
    if let Some(qty) = qty {
        sqlx::query("UPDATE holdings SET qty = $2 WHERE id = $1")
            .bind(id)
            .bind(qty)
            .execute(db)
            .await
            .unwrap();
    }
    if let Some(amount) = amount {
        sqlx::query("UPDATE holdings SET amount = $2 WHERE id = $1")
            .bind(id)
            .bind(amount)
            .execute(db)
            .await
            .unwrap();
    }
    if let Some(price) = price {
        sqlx::query("UPDATE holdings SET price = $2 WHERE id = $1")
            .bind(id)
            .bind(price)
            .execute(db)
            .await
            .unwrap();
    }
    if let Some(cost_basis) = cost_basis {
        sqlx::query("UPDATE holdings SET cost_basis = $2 WHERE id = $1")
            .bind(id)
            .bind(cost_basis)
            .execute(db)
            .await
            .unwrap();
    }
}

/// `holding.update_columns(cost_basis:, cost_basis_source:)`.
pub async fn update_cost_basis_columns(
    db: &Db,
    id: Uuid,
    cost_basis: Option<Decimal>,
    source: Option<&str>,
) {
    sqlx::query("UPDATE holdings SET cost_basis = $2, cost_basis_source = $3 WHERE id = $1")
        .bind(id)
        .bind(cost_basis)
        .bind(source)
        .execute(db)
        .await
        .unwrap();
}

/// `holding.update_columns(security_locked:)` and the provider link, as Sure sets them.
pub async fn set_security_columns(
    db: &Db,
    id: Uuid,
    security_locked: bool,
    provider_security: Option<Uuid>,
) {
    sqlx::query(
        "UPDATE holdings SET security_locked = $2, provider_security_id = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(security_locked)
    .bind(provider_security)
    .execute(db)
    .await
    .unwrap();
}

/// `Holding.where(id:).update_all(amount:)`.
pub async fn update_holding_amount(db: &Db, id: Uuid, amount: Decimal) {
    sqlx::query("UPDATE holdings SET amount = $2 WHERE id = $1")
        .bind(id)
        .bind(amount)
        .execute(db)
        .await
        .unwrap();
}

/// `holding.update_columns(updated_at:)` is in `common`; this sets a holding's date column.
pub async fn set_holding_date(db: &Db, id: Uuid, date: NaiveDate) {
    sqlx::query("UPDATE holdings SET date = $2 WHERE id = $1")
        .bind(id)
        .bind(date)
        .execute(db)
        .await
        .unwrap();
}

/// What a test sets on a `HoldingLot` it creates (`HoldingLot.create!(...)`).
#[derive(Clone)]
pub struct LotSpec {
    pub account: Uuid,
    pub security: Uuid,
    pub source_entry: Option<Uuid>,
    pub qty: Decimal,
    pub currency: String,
    pub acquired_on: Option<NaiveDate>,
    pub manual_total_cost: Option<Decimal>,
    pub unit_cost: Option<Decimal>,
    pub origin_security: Option<Uuid>,
    pub clamped: bool,
}

impl LotSpec {
    pub fn new(account: Uuid, security: Uuid, qty: Decimal, currency: &str) -> LotSpec {
        LotSpec {
            account,
            security,
            source_entry: None,
            qty,
            currency: currency.to_string(),
            acquired_on: None,
            manual_total_cost: None,
            unit_cost: None,
            origin_security: None,
            clamped: false,
        }
    }
}

/// `HoldingLot.create!(...)`.
pub async fn insert_lot(db: &Db, spec: &LotSpec) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO holding_lots (account_id, security_id, source_entry_id, qty, currency, acquired_on, \
           manual_total_cost, unit_cost, origin_security_id, clamped, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, now(), now()) RETURNING id",
    )
    .bind(spec.account)
    .bind(spec.security)
    .bind(spec.source_entry)
    .bind(spec.qty)
    .bind(&spec.currency)
    .bind(spec.acquired_on)
    .bind(spec.manual_total_cost)
    .bind(spec.unit_cost)
    .bind(spec.origin_security)
    .bind(spec.clamped)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `account.update!(cost_basis_method: "fifo")`.
pub async fn set_cost_basis_method(db: &Db, account: Uuid, method: &str) {
    sqlx::query("UPDATE accounts SET cost_basis_method = $2 WHERE id = $1")
        .bind(account)
        .bind(method)
        .execute(db)
        .await
        .unwrap();
}

/// `holding.update!(...)`: applies `change` to the row and saves it, running the holding's save path.
pub async fn update(holding: &mut Holding, db: &Db, change: impl FnOnce(&mut KHolding)) {
    change(&mut holding.row);
    holding.save(db).await.unwrap();
}

/// `AccountProvider.create!(account:, provider: plaid_accounts(:one))`: the link a Plaid account
/// holds, written by SQL from the fixture's row.
pub async fn plaid_provider_link(db: &Db, account: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO account_providers (account_id, provider_id, provider_type, created_at, updated_at) \
         VALUES ($1, $2, 'PlaidAccount', now(), now()) RETURNING id",
    )
    .bind(account)
    .bind(kernel::test_support::identify("one"))
    .fetch_one(db)
    .await
    .unwrap()
}

/// `entry.entryable.update!(extra: raw)`: the trade's `extra` column written as JSON text, so a
/// test can store a number too long for serde_json, as Sure's `10**131071` is.
pub async fn set_trade_extra_json(db: &Db, entry_id: Uuid, json: &str) {
    sqlx::query(
        "UPDATE trades SET extra = $2::jsonb \
         WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)",
    )
    .bind(entry_id)
    .bind(json)
    .execute(db)
    .await
    .unwrap();
}

/// `account.trades.each { |trade| trade.update!(investment_activity_label: label) }`.
pub async fn set_account_trade_labels(db: &Db, account: Uuid, label: Option<&str>) {
    sqlx::query(
        "UPDATE trades SET investment_activity_label = $2 \
         WHERE id IN (SELECT entryable_id FROM entries WHERE account_id = $1 AND entryable_type = 'Trade')",
    )
    .bind(account)
    .bind(label)
    .execute(db)
    .await
    .unwrap();
}

/// `Security::Price.find_by!`-style lookup of the price on `date`.
pub async fn price_on(db: &Db, security: Uuid, date: NaiveDate) -> Decimal {
    sqlx::query_scalar("SELECT price FROM security_prices WHERE security_id = $1 AND date = $2")
        .bind(security)
        .bind(date)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `create_trade(security, account:, qty:, date:, price:, currency:, fee:)`: a trade whose price
/// and currency are given, labelled Buy or Sell by the sign of `qty`.
pub async fn trade(
    db: &Db,
    account: Uuid,
    security: Uuid,
    qty: i64,
    date: NaiveDate,
    price: &str,
) -> common::TradeEntry {
    create_trade_fx(
        db,
        account,
        security,
        Decimal::from(qty),
        date,
        dec(price),
        "USD",
        Decimal::ZERO,
    )
    .await
}

/// `create_trade` with a currency and a fee.
pub async fn trade_in(
    db: &Db,
    account: Uuid,
    security: Uuid,
    qty: i64,
    date: NaiveDate,
    price: &str,
    currency: &str,
    fee: &str,
) -> common::TradeEntry {
    create_trade_fx(
        db,
        account,
        security,
        Decimal::from(qty),
        date,
        dec(price),
        currency,
        dec(fee),
    )
    .await
}

/// Runs `future` and returns its output with the SQL statements it issued (`assert_queries_count`
/// and `capture_sql_queries` in Sure).
pub async fn queries<F: std::future::Future>(future: F) -> (F::Output, Vec<String>) {
    kernel::test_support::capture_sql(future).await
}

/// The statements that read the trades table.
pub fn trade_queries(statements: &[String]) -> usize {
    statements
        .iter()
        .filter(|sql| sql.contains("FROM trades") || sql.contains("JOIN trades"))
        .count()
}

/// The statements that read the split table.
pub fn split_queries(statements: &[String]) -> usize {
    statements
        .iter()
        .filter(|sql| sql.contains("security_splits"))
        .count()
}
