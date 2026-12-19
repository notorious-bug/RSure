//! Shared setup for the holdings tests: a fresh database with Sure's fixtures, and SQL inserts for
//! the rows Sure's test helpers create (`EntriesTestHelper#create_trade`, `Security::Price.create!`,
//! `Holding.create!`, `ExchangeRate.create!`, `Security::Split.create!`, `AccountProvider.create!`).
#![allow(dead_code)]
#![allow(clippy::too_many_arguments)]

use chrono::{Duration, NaiveDate, NaiveDateTime, Utc};
use feat_investments::engine::portfolio_cache::{
    AccountCtx, EntryTrade, PortfolioCache, PriceQuote,
};
use kernel::db::Db;
use kernel::test_support::{self, TestDb, identify};
use rust_decimal::Decimal;
use uuid::Uuid;

/// `Date.current`: the real UTC date, so fixture ERB dates and test dates agree.
pub fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// `n.days.ago.to_date`.
pub fn days_ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

/// `n.days.from_now.to_date`.
pub fn days_from_now(days: i64) -> NaiveDate {
    today() + Duration::days(days)
}

/// `n.hours.ago`.
pub fn hours_ago(hours: i64) -> NaiveDateTime {
    Utc::now().naive_utc() - Duration::hours(hours)
}

/// `families(:empty)`.
pub fn empty_family() -> Uuid {
    identify("empty")
}

/// A fresh database with Sure's fixtures loaded.
pub async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.expect("fixtures load");
    db
}

/// `Account.create!` with an `Investment`.
pub async fn create_account(
    db: &Db,
    family_id: Uuid,
    name: &str,
    currency: &str,
    balance: i64,
) -> Uuid {
    let accountable_id: Uuid = sqlx::query_scalar(
        "INSERT INTO investments (created_at, updated_at) VALUES (now(), now()) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency, balance, \
           cash_balance, status, created_at, updated_at) \
         VALUES ($1, $2, 'Investment', $3, $4, $5, 0, 'active', now(), now()) RETURNING id",
    )
    .bind(family_id)
    .bind(name)
    .bind(accountable_id)
    .bind(currency)
    .bind(Decimal::from(balance))
    .fetch_one(db)
    .await
    .unwrap()
}

/// `Security.create!(ticker:, name:, exchange_operating_mic:)`.
pub async fn create_security(db: &Db, ticker: &str, name: &str, mic: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO securities (ticker, name, exchange_operating_mic, created_at, updated_at) \
         VALUES ($1, $2, $3, now(), now()) RETURNING id",
    )
    .bind(ticker)
    .bind(name)
    .bind(mic)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `Security::Price.create!`.
pub async fn create_price(
    db: &Db,
    security_id: Uuid,
    date: NaiveDate,
    price: Decimal,
    currency: &str,
) {
    sqlx::query(
        "INSERT INTO security_prices (security_id, date, price, currency, carried_forward, provisional, \
           created_at, updated_at) VALUES ($1, $2, $3, $4, false, false, now(), now())",
    )
    .bind(security_id)
    .bind(date)
    .bind(price)
    .bind(currency)
    .execute(db)
    .await
    .unwrap();
}

/// `Security::Split.create!` with source "manual".
pub async fn create_split(
    db: &Db,
    security_id: Uuid,
    ex_date: NaiveDate,
    numerator: i32,
    denominator: i32,
) {
    sqlx::query(
        "INSERT INTO security_splits (security_id, ex_date, numerator, denominator, source, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'manual', now(), now())",
    )
    .bind(security_id)
    .bind(ex_date)
    .bind(numerator)
    .bind(denominator)
    .execute(db)
    .await
    .unwrap();
}

/// `ExchangeRate.create!`.
pub async fn create_rate(db: &Db, from: &str, to: &str, date: NaiveDate, rate: Decimal) {
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, now(), now())",
    )
    .bind(from)
    .bind(to)
    .bind(date)
    .bind(rate)
    .execute(db)
    .await
    .unwrap();
}

/// What a test needs of a trade entry it created.
#[derive(Debug, Clone)]
pub struct TradeEntry {
    pub entry_id: Uuid,
    pub date: NaiveDate,
    pub price: Decimal,
}

/// The fields of a trade entry `insert_trade` writes.
pub struct TradeSpec<'a> {
    pub name: &'a str,
    pub date: NaiveDate,
    pub amount: Decimal,
    pub qty: Decimal,
    pub price: Decimal,
    pub currency: &'a str,
    pub label: Option<&'a str>,
}

/// `account.entries.create!(entryable: Trade.new(...))`.
pub async fn insert_trade(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    spec: TradeSpec<'_>,
) -> TradeEntry {
    let trade_id: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, fee, currency, investment_activity_label, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, 0, $4, $5, now(), now()) RETURNING id",
    )
    .bind(security_id)
    .bind(spec.qty)
    .bind(spec.price)
    .bind(spec.currency)
    .bind(spec.label)
    .fetch_one(db)
    .await
    .unwrap();
    let entry_id: Uuid = sqlx::query_scalar(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'Trade', $6, now(), now()) RETURNING id",
    )
    .bind(account_id)
    .bind(spec.name)
    .bind(spec.date)
    .bind(spec.amount)
    .bind(spec.currency)
    .bind(trade_id)
    .fetch_one(db)
    .await
    .unwrap();
    TradeEntry {
        entry_id,
        date: spec.date,
        price: spec.price,
    }
}

/// `create_trade(security, account:, qty:, date:, price:)`: a buy or a sell at `price`, in USD.
pub async fn create_trade(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    qty: Decimal,
    date: NaiveDate,
    price: Decimal,
) -> TradeEntry {
    let label = if qty > Decimal::ZERO { "Buy" } else { "Sell" };
    insert_trade(
        db,
        account_id,
        security_id,
        TradeSpec {
            name: "Trade",
            date,
            amount: qty * price,
            qty,
            price,
            currency: "USD",
            label: Some(label),
        },
    )
    .await
}

/// A trade at no price that moves units without a price: `create_movement` with `label`.
pub async fn create_movement_labelled(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    qty: Decimal,
    date: NaiveDate,
    label: Option<&str>,
) -> TradeEntry {
    insert_trade(
        db,
        account_id,
        security_id,
        TradeSpec {
            name: label.unwrap_or("Trade"),
            date,
            amount: Decimal::ZERO,
            qty,
            price: Decimal::ZERO,
            currency: "USD",
            label,
        },
    )
    .await
}

/// `create_movement` with its default label, `Trade::TRANSFER_LABEL`.
pub async fn create_movement(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    qty: Decimal,
    date: NaiveDate,
) -> TradeEntry {
    create_movement_labelled(db, account_id, security_id, qty, date, Some("Transfer")).await
}

/// `Holding.create!` (calculated when `provider` is None).
#[derive(Debug, Clone)]
pub struct HoldingRow {
    pub date: NaiveDate,
    pub price: Decimal,
}

pub async fn create_holding(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    date: NaiveDate,
    qty: Decimal,
    price: Decimal,
    amount: Decimal,
    currency: &str,
    provider: Option<Uuid>,
) -> HoldingRow {
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           account_provider_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now(), now())",
    )
    .bind(account_id)
    .bind(security_id)
    .bind(date)
    .bind(qty)
    .bind(price)
    .bind(amount)
    .bind(currency)
    .bind(provider)
    .execute(db)
    .await
    .unwrap();
    HoldingRow { date, price }
}

/// A holding the provider reported: quantity 1 at `price`, linked to `provider`.
pub async fn provider_holding(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    provider: Uuid,
    date: NaiveDate,
    price: Decimal,
    currency: &str,
) -> HoldingRow {
    create_holding(
        db,
        account_id,
        security_id,
        date,
        Decimal::ONE,
        price,
        price,
        currency,
        Some(provider),
    )
    .await
}

/// The account provider every provider holding of `account_id` is linked through: a CoinStats
/// account of the family (`@account.family.coinstats_items.create!` and `AccountProvider.create!`).
pub async fn provider_link(db: &Db, family_id: Uuid, account_id: Uuid) -> Uuid {
    let item_id: Uuid = sqlx::query_scalar(
        "INSERT INTO coinstats_items (api_key, family_id, name, created_at, updated_at) \
         VALUES ('test-key', $1, 'CoinStats', now(), now()) RETURNING id",
    )
    .bind(family_id)
    .fetch_one(db)
    .await
    .unwrap();
    let provider_id: Uuid = sqlx::query_scalar(
        "INSERT INTO coinstats_accounts (coinstats_item_id, name, currency, created_at, updated_at) \
         VALUES ($1, 'Provider', 'USD', now(), now()) RETURNING id",
    )
    .bind(item_id)
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO account_providers (account_id, provider_id, provider_type, created_at, updated_at) \
         VALUES ($1, $2, 'CoinstatsAccount', now(), now()) RETURNING id",
    )
    .bind(account_id)
    .bind(provider_id)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `Security::Price.destroy_all`.
pub async fn destroy_prices(db: &Db) {
    sqlx::query("DELETE FROM security_prices")
        .execute(db)
        .await
        .unwrap();
}

/// `Entry.delete_all`.
pub async fn destroy_entries(db: &Db) {
    sqlx::query("DELETE FROM entries")
        .execute(db)
        .await
        .unwrap();
}

/// `entry.update_all(created_at:)`.
pub async fn set_created_at(db: &Db, entry_id: Uuid, created_at: NaiveDateTime) {
    sqlx::query("UPDATE entries SET created_at = $2 WHERE id = $1")
        .bind(entry_id)
        .bind(created_at)
        .execute(db)
        .await
        .unwrap();
}

/// `entry.update_all(id:)`.
pub async fn set_entry_id(db: &Db, entry_id: Uuid, new_id: Uuid) {
    sqlx::query("UPDATE entries SET id = $2 WHERE id = $1")
        .bind(entry_id)
        .bind(new_id)
        .execute(db)
        .await
        .unwrap();
}

/// `Holding::PortfolioCache.new(account, use_holdings:)`.
pub async fn cache(db: &Db, account_id: Uuid, use_holdings: bool) -> PortfolioCache {
    let account = AccountCtx::load(db, account_id, today()).await.unwrap();
    PortfolioCache::load(db, &account, use_holdings, None, today())
        .await
        .unwrap()
}

/// `cache.get_price(security, date)`.
pub fn price(cache: &PortfolioCache, security_id: Uuid, date: NaiveDate) -> Option<PriceQuote> {
    cache.get_price(security_id, date, None).unwrap()
}

/// `cache.get_price(security, date, source:)`.
pub fn price_from(
    cache: &PortfolioCache,
    security_id: Uuid,
    date: NaiveDate,
    source: &str,
) -> Option<PriceQuote> {
    cache.get_price(security_id, date, Some(source)).unwrap()
}

/// `cache.get_trades(date:)` as entry ids.
pub fn trade_ids(cache: &PortfolioCache, date: Option<NaiveDate>) -> Vec<Uuid> {
    cache
        .get_trades(date)
        .into_iter()
        .map(|trade: &EntryTrade| trade.entry.id)
        .collect()
}

/// `Security.create!(ticker:, name:)` with no exchange: the mic is NULL.
pub async fn create_ticker(db: &Db, ticker: &str, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO securities (ticker, name, created_at, updated_at) \
         VALUES ($1, $2, now(), now()) RETURNING id",
    )
    .bind(ticker)
    .bind(name)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `create_trade(security, account:, qty:, date:, price:, currency:, fee:)`: a trade in `currency`
/// with a fee, labelled Buy or Sell by its sign as Sure labels it.
pub async fn create_trade_fx(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    qty: Decimal,
    date: NaiveDate,
    price: Decimal,
    currency: &str,
    fee: Decimal,
) -> TradeEntry {
    let label = if qty > Decimal::ZERO { "Buy" } else { "Sell" };
    let trade_id: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, fee, currency, investment_activity_label, \
           created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, now(), now()) RETURNING id",
    )
    .bind(security_id)
    .bind(qty)
    .bind(price)
    .bind(fee)
    .bind(currency)
    .bind(label)
    .fetch_one(db)
    .await
    .unwrap();
    let entry_id: Uuid = sqlx::query_scalar(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, \
           created_at, updated_at) \
         VALUES ($1, 'Trade', $2, $3, $4, 'Trade', $5, now(), now()) RETURNING id",
    )
    .bind(account_id)
    .bind(date)
    .bind(qty * price)
    .bind(currency)
    .bind(trade_id)
    .fetch_one(db)
    .await
    .unwrap();
    TradeEntry {
        entry_id,
        date,
        price,
    }
}

/// `entry.entryable.update!(investment_activity_label: label)`.
pub async fn set_trade_label(db: &Db, entry_id: Uuid, label: &str) {
    sqlx::query(
        "UPDATE trades SET investment_activity_label = $2 \
         WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)",
    )
    .bind(entry_id)
    .bind(label)
    .execute(db)
    .await
    .unwrap();
}

/// `entry.entryable.update!(exchange_rate: rate)`: the rate a trade carries itself, in `extra`.
pub async fn set_trade_exchange_rate(db: &Db, entry_id: Uuid, rate: Decimal) {
    sqlx::query(
        "UPDATE trades SET extra = jsonb_set(extra, '{exchange_rate}', to_jsonb($2::numeric)) \
         WHERE id = (SELECT entryable_id FROM entries WHERE id = $1)",
    )
    .bind(entry_id)
    .bind(rate)
    .execute(db)
    .await
    .unwrap();
}

/// `account.entries.destroy_all`.
pub async fn destroy_account_entries(db: &Db, account_id: Uuid) {
    sqlx::query("DELETE FROM entries WHERE account_id = $1")
        .bind(account_id)
        .execute(db)
        .await
        .unwrap();
}

/// `account.holdings.destroy_all`.
pub async fn destroy_account_holdings(db: &Db, account_id: Uuid) {
    sqlx::query("DELETE FROM holdings WHERE account_id = $1")
        .bind(account_id)
        .execute(db)
        .await
        .unwrap();
}

/// `holding.update_columns(updated_at:)` on the holding of `security_id` dated `date`.
pub async fn set_holding_updated_at(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    date: NaiveDate,
    updated_at: NaiveDateTime,
) {
    sqlx::query(
        "UPDATE holdings SET updated_at = $4 WHERE account_id = $1 AND security_id = $2 AND date = $3",
    )
    .bind(account_id)
    .bind(security_id)
    .bind(date)
    .bind(updated_at)
    .execute(db)
    .await
    .unwrap();
}

/// `ExchangeRate.stubs(:find_or_fetch_rate).returns(nil)`: no stored rate converts anything.
pub async fn destroy_rates(db: &Db) {
    sqlx::query("DELETE FROM exchange_rates")
        .execute(db)
        .await
        .unwrap();
}

/// `holding.update!(price_at_parity: true)` for every holding of the account on `date`.
pub async fn mark_holdings_at_parity(db: &Db, account_id: Uuid, date: NaiveDate) {
    sqlx::query("UPDATE holdings SET price_at_parity = true WHERE account_id = $1 AND date = $2")
        .bind(account_id)
        .bind(date)
        .execute(db)
        .await
        .unwrap();
}
