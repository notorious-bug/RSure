//! Ports of `test/models/security/price/import_windows_test.rb`: `Security::Price::ImportWindows`.
//!
//! Sure's tests create rows in order and rely on `updated_at` to say which change came last. The
//! helpers here write each row's `updated_at` explicitly, `T0` for the first rows and later offsets
//! for the rows a test changes afterwards, so the same ordering holds without sleeping.

use chrono::{Duration, NaiveDate, NaiveDateTime, Utc};
use kernel::db::Db;
use kernel::test_support::{self, TestDb};
use market_data::prices::import_windows::{Window, for_account};
use rust_decimal::Decimal;
use uuid::Uuid;

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// `n.days.ago.to_date`.
fn ago(days: i64) -> NaiveDate {
    today() - Duration::days(days)
}

/// The base timestamp of the test's first rows. Later changes are offsets of it.
fn t0() -> NaiveDateTime {
    Utc::now().naive_utc() - Duration::hours(1)
}

fn at(base: NaiveDateTime, minutes: i64) -> NaiveDateTime {
    base + Duration::minutes(minutes)
}

async fn new_db() -> TestDb {
    test_support::test_db().await
}

/// `Family.create!(name: "Smith", currency: "USD")`, then `family.accounts.create!` with an
/// investment accountable. Returns the account id.
async fn investment_account(db: &Db) -> Uuid {
    let now = Utc::now().naive_utc();
    let family: Uuid = sqlx::query_scalar(
        "INSERT INTO families (name, currency, created_at, updated_at) VALUES ('Smith', 'USD', $1, $1) RETURNING id",
    )
    .bind(now)
    .fetch_one(db)
    .await
    .expect("family inserted");
    let investment: Uuid = sqlx::query_scalar(
        "INSERT INTO investments (created_at, updated_at) VALUES ($1, $1) RETURNING id",
    )
    .bind(now)
    .fetch_one(db)
    .await
    .expect("investment inserted");
    sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, balance, currency, accountable_type, accountable_id, created_at, updated_at) \
         VALUES ($1, 'Brokerage', 0, 'USD', 'Investment', $2, $3, $3) RETURNING id",
    )
    .bind(family)
    .bind(investment)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("account inserted")
}

/// `Security.create!(ticker: ...)`.
async fn security(db: &Db, ticker: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO securities (ticker, exchange_operating_mic, created_at, updated_at) \
         VALUES ($1, 'XNAS', now(), now()) RETURNING id",
    )
    .bind(ticker)
    .fetch_one(db)
    .await
    .expect("security inserted")
}

/// `account.entries.create!(..., entryable: Trade.new(...))`: an entry and its trade. Returns the
/// trade id.
async fn trade(
    db: &Db,
    account: Uuid,
    security: Uuid,
    day: NaiveDate,
    qty: i64,
    updated_at: NaiveDateTime,
) -> Uuid {
    let trade_id: Uuid = sqlx::query_scalar(
        "INSERT INTO trades (security_id, qty, price, currency, created_at, updated_at) \
         VALUES ($1, $2, 100, 'USD', $3, $3) RETURNING id",
    )
    .bind(security)
    .bind(Decimal::from(qty))
    .bind(updated_at)
    .fetch_one(db)
    .await
    .expect("trade inserted");
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, created_at, updated_at) \
         VALUES ($1, 'Trade', $2, 0, 'USD', 'Trade', $3, $4, $4)",
    )
    .bind(account)
    .bind(day)
    .bind(trade_id)
    .bind(updated_at)
    .execute(db)
    .await
    .expect("entry inserted");
    trade_id
}

/// `account.holdings.create!(security:, date:, qty:, ...)`, optionally linked to a provider account.
async fn holding(
    db: &Db,
    account: Uuid,
    security: Uuid,
    day: NaiveDate,
    qty: i64,
    updated_at: NaiveDateTime,
    account_provider: Option<Uuid>,
) {
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, account_provider_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 100, $4 * 100, 'USD', $5, $6, $6)",
    )
    .bind(account)
    .bind(security)
    .bind(day)
    .bind(Decimal::from(qty))
    .bind(account_provider)
    .bind(updated_at)
    .execute(db)
    .await
    .expect("holding inserted");
}

/// The window the account gives a security, which the test expects to exist.
async fn window(db: &Db, account: Uuid, security: Uuid) -> Window {
    *for_account(db, account, today())
        .await
        .expect("windows computed")
        .get(&security)
        .expect("security has a window")
}

/// Sure's `closed_manual_position`: bought 10, sold 10, holdings rebuilt to zero through today.
/// Returns the account, the security and the closing trade.
async fn closed_manual_position(db: &Db, ticker: &str) -> (Uuid, Uuid, Uuid) {
    let account = investment_account(db).await;
    let security = security(db, ticker).await;
    let base = t0();
    trade(db, account, security, ago(20), 10, base).await;
    let sell = trade(db, account, security, ago(10), -10, base).await;
    holding(db, account, security, ago(15), 10, at(base, 10), None).await;
    holding(db, account, security, today(), 0, at(base, 10), None).await;
    (account, security, sell)
}

/// Sure: "uses the last positive holding for a closed position without trades"
#[tokio::test]
async fn uses_the_last_positive_holding_for_a_closed_position_without_trades() {
    let db = new_db().await;
    let account = investment_account(&db).await;
    let security = security(&db, "HIST").await;
    let base = t0();
    holding(&db, account, security, ago(10), 2, at(base, 10), None).await;
    holding(&db, account, security, today(), 0, at(base, 10), None).await;

    let window = window(&db, account, security).await;

    assert_eq!(window.start_date, ago(10));
    assert_eq!(window.end_date, ago(10));
}

/// Sure: "recognizes a new manual buy before holdings are rematerialized"
#[tokio::test]
async fn recognizes_a_new_manual_buy_before_holdings_are_rematerialized() {
    let db = new_db().await;
    let account = investment_account(&db).await;
    let security = security(&db, "REOPEN").await;
    let base = t0();
    let buy_date = ago(20);
    trade(&db, account, security, buy_date, 1, base).await;
    trade(&db, account, security, ago(10), -1, base).await;
    holding(&db, account, security, today(), 0, at(base, 10), None).await;
    trade(&db, account, security, ago(2), 1, at(base, 20)).await;

    let window = window(&db, account, security).await;

    assert_eq!(window.start_date, buy_date);
    assert_eq!(window.end_date, today());
}

/// Sure: "a materialized zero holding closes a position even when raw trade quantities are positive"
#[tokio::test]
async fn a_materialized_zero_holding_closes_a_position_even_when_raw_trade_quantities_are_positive()
{
    let db = new_db().await;
    let account = investment_account(&db).await;
    let security = security(&db, "SPLIT").await;
    let base = t0();
    let sell_date = ago(5);
    trade(&db, account, security, ago(30), 10, base).await;
    // A 1-for-10 reverse split leaves one share to sell. The split is reflected in the
    // materialized holdings, not in the original trade quantities.
    trade(&db, account, security, sell_date, -1, base).await;
    holding(
        &db,
        account,
        security,
        sell_date - Duration::days(1),
        1,
        at(base, 10),
        None,
    )
    .await;
    holding(&db, account, security, today(), 0, at(base, 10), None).await;

    let trade_sum: Decimal = sqlx::query_scalar(
        "SELECT SUM(t.qty) FROM trades t JOIN entries e ON e.entryable_id = t.id AND e.entryable_type = 'Trade' WHERE e.account_id = $1",
    )
    .bind(account)
    .fetch_one(&*db)
    .await
    .expect("sum");
    assert_eq!(trade_sum, Decimal::from(9));
    assert_eq!(window(&db, account, security).await.end_date, sell_date);
}

/// Sure: "recognizes a buy after a closed provider snapshot"
///
/// Sure links a CoinStats account here. The link's provider table is out of scope, and the windows
/// read only the link's id and type, so the link is a row of a provider type with no table behind
/// it, as in `account_providers`' own tests.
#[tokio::test]
async fn recognizes_a_buy_after_a_closed_provider_snapshot() {
    let db = new_db().await;
    let account = investment_account(&db).await;
    let security = security(&db, "LINKED").await;
    let base = t0();
    let account_provider: Uuid = sqlx::query_scalar(
        "INSERT INTO account_providers (account_id, provider_id, provider_type, created_at, updated_at) \
         VALUES ($1, gen_random_uuid(), 'CoinstatsAccount', now(), now()) RETURNING id",
    )
    .bind(account)
    .fetch_one(&*db)
    .await
    .expect("account provider inserted");
    let first_held_date = ago(20);
    holding(
        &db,
        account,
        security,
        first_held_date,
        1,
        at(base, 10),
        Some(account_provider),
    )
    .await;
    holding(
        &db,
        account,
        security,
        ago(10),
        0,
        at(base, 10),
        Some(account_provider),
    )
    .await;
    holding(&db, account, security, today(), 0, at(base, 10), None).await;
    trade(&db, account, security, ago(2), 1, at(base, 20)).await;

    let window = window(&db, account, security).await;

    assert_eq!(window.start_date, first_held_date);
    assert_eq!(window.end_date, today());
}

/// Sure: "an edited closing trade reopens the position before holdings are rematerialized"
#[tokio::test]
async fn an_edited_closing_trade_reopens_the_position_before_holdings_are_rematerialized() {
    let db = new_db().await;
    let (account, security, sell) = closed_manual_position(&db, "EDITED").await;
    // Editing the closing trade reopens the position before holdings are rebuilt. The edit changes
    // no buy, so only the trade's own update time shows it.
    sqlx::query("UPDATE trades SET qty = -5, updated_at = $2 WHERE id = $1")
        .bind(sell)
        .bind(at(t0(), 20))
        .execute(&*db)
        .await
        .expect("trade edited");

    assert_eq!(window(&db, account, security).await.end_date, today());
}

/// Sure: "a short sale after a closed position reopens it before rematerialization"
#[tokio::test]
async fn a_short_sale_after_a_closed_position_reopens_it_before_rematerialization() {
    let db = new_db().await;
    let (account, security, _sell) = closed_manual_position(&db, "SHORTED").await;
    trade(&db, account, security, ago(2), -5, at(t0(), 20)).await;

    assert_eq!(window(&db, account, security).await.end_date, today());
}

/// Sure: "a trade with no quantity does not abort the windows"
#[tokio::test]
async fn a_trade_with_no_quantity_does_not_abort_the_windows() {
    let db = new_db().await;
    let account = investment_account(&db).await;
    let security = security(&db, "NULLQTY").await;
    trade(&db, account, security, ago(10), 1, t0()).await;
    sqlx::query("UPDATE trades SET qty = NULL")
        .execute(&*db)
        .await
        .expect("qty cleared");

    for_account(&db, account, today())
        .await
        .expect("windows computed");
}
