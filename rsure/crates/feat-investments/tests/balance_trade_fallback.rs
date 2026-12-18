//! Port of the trade-fallback tests of test/models/balance/materializer_test.rb: a linked account
//! whose provider sends balances but no positions builds its holdings from its recorded trades,
//! while the balance stays anchored on the provider's figure.

mod common;

use chrono::{NaiveDate, Utc};
use common::*;
use engine_balances::cache::HoldingsSource;
use engine_balances::calc::Strategy;
use engine_balances::materializer::Materializer;
use feat_investments::engine::materializer::materialize_account;
use kernel::db::Db;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `Balance::Materializer.new(account, strategy: :reverse).materialize_balances`, with the holdings
/// materialized first as the sync does.
async fn materialize(db: &Db, family: Uuid, account: Uuid) {
    let values = materialize_account(db, family, account, Utc::now())
        .await
        .unwrap();
    Materializer::new(account, Strategy::Reverse, today())
        .holdings(HoldingsSource::Provided(values))
        .materialize_balances(db)
        .await
        .unwrap();
}

/// `linked_investment_account`: a CoinStats-linked account holding 10,000 in cash.
async fn linked_investment_account(db: &Db) -> Uuid {
    let account = create_account(db, empty_family(), "Linked brokerage", "USD", 10_000).await;
    sqlx::query("UPDATE accounts SET cash_balance = 10000 WHERE id = $1")
        .bind(account)
        .execute(db)
        .await
        .unwrap();
    provider_link(db, empty_family(), account).await;
    account
}

/// `create_valuation(account:, amount:, date:, kind: "current_anchor")`.
async fn current_anchor(db: &Db, account: Uuid, date: NaiveDate, amount: Decimal) {
    let valuation: Uuid = sqlx::query_scalar(
        "INSERT INTO valuations (kind, created_at, updated_at) VALUES ('current_anchor', now(), now()) \
         RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, \
           created_at, updated_at) \
         VALUES ($1, 'Current balance', $2, $3, 'USD', 'Valuation', $4, now(), now())",
    )
    .bind(account)
    .bind(date)
    .bind(amount)
    .bind(valuation)
    .execute(db)
    .await
    .unwrap();
}

/// Prices from `from` days ago through yesterday at `price`, and today's at `today_price`.
async fn price_run(db: &Db, security: Uuid, from: i64, price: Decimal, today_price: Decimal) {
    for days in (1..=from).rev() {
        create_price(db, security, days_ago(days), price, "USD").await;
    }
    create_price(db, security, today(), today_price, "USD").await;
}

/// `linked_account_with_trade`: bought 2 at 200 five days ago; the price is 200 until yesterday's
/// balance anchor and 210 today.
async fn linked_account_with_trade(db: &Db) -> (Uuid, Uuid) {
    let account = linked_investment_account(db).await;
    let security = create_ticker(db, "TRDX", "Traded").await;
    price_run(db, security, 5, dec!(200), dec!(210)).await;
    create_trade(db, account, security, dec!(2), days_ago(5), dec!(200)).await;
    current_anchor(db, account, days_ago(1), dec!(10000)).await;
    (account, security)
}

async fn cash_and_balance(db: &Db, account: Uuid) -> (Decimal, Decimal) {
    sqlx::query_as("SELECT cash_balance, balance FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `account.current_holdings.find_by(security:)&.qty`: the latest row's quantity, when it is not 0.
async fn current_qty(db: &Db, account: Uuid, security: Uuid) -> Option<Decimal> {
    let qty: Option<Decimal> = sqlx::query_scalar(
        "SELECT qty FROM holdings WHERE account_id = $1 AND security_id = $2 ORDER BY date DESC LIMIT 1",
    )
    .bind(account)
    .bind(security)
    .fetch_optional(db)
    .await
    .unwrap();
    qty.filter(|qty| !qty.is_zero())
}

async fn negative_rows(db: &Db, account: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM holdings WHERE account_id = $1 AND qty < 0")
        .bind(account)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn delete_trades(db: &Db, account: Uuid) {
    destroy_account_entries(db, account).await;
    // The anchor goes with the entries; put it back, as the provider's balance stays.
    current_anchor(db, account, days_ago(1), dec!(10000)).await;
}

/// Sure: "a linked account with trades and no provider snapshot materializes positions from trades"
#[tokio::test]
async fn a_linked_account_with_trades_and_no_provider_snapshot_materializes_positions_from_trades()
{
    let db = fixture_db().await;
    let (account, security) = linked_account_with_trade(&db).await;

    materialize(&db, empty_family(), account).await;

    assert_eq!(
        Some(dec!(2)),
        current_qty(&db, account, security).await,
        "the trade should produce a position"
    );
    // Cash is what the holdings leave of the provider's balance on its anchor date (yesterday,
    // price 200), the newest balance row. The balance stays the provider's total.
    assert_eq!(
        (dec!(10000) - dec!(2) * dec!(200), dec!(10000)),
        cash_and_balance(&db, account).await
    );
}

/// Sure: "a linked account with a provider snapshot keeps the provider's holdings and cash"
#[tokio::test]
async fn a_linked_account_with_a_provider_snapshot_keeps_the_provider_s_holdings_and_cash() {
    let db = fixture_db().await;
    let (account, security) = linked_account_with_trade(&db).await;
    sqlx::query("UPDATE accounts SET cash_balance = 3000 WHERE id = $1")
        .bind(account)
        .execute(&*db)
        .await
        .unwrap();
    let provider: Uuid =
        sqlx::query_scalar("SELECT id FROM account_providers WHERE account_id = $1")
            .bind(account)
            .fetch_one(&*db)
            .await
            .unwrap();
    create_holding(
        &db,
        account,
        security,
        today(),
        dec!(5),
        dec!(210),
        dec!(1050),
        "USD",
        Some(provider),
    )
    .await;

    materialize(&db, empty_family(), account).await;

    assert_eq!(Some(dec!(5)), current_qty(&db, account, security).await);
    assert_eq!(dec!(3000), cash_and_balance(&db, account).await.0);
}

/// Sure: "a linked account with no provider snapshot and no trades gets no holdings and no cash write"
#[tokio::test]
async fn a_linked_account_with_no_provider_snapshot_and_no_trades_gets_no_holdings_and_no_cash_write()
 {
    let db = fixture_db().await;
    let account = linked_investment_account(&db).await;
    sqlx::query("UPDATE accounts SET cash_balance = 7000 WHERE id = $1")
        .bind(account)
        .execute(&*db)
        .await
        .unwrap();
    current_anchor(&db, account, days_ago(1), dec!(10000)).await;

    materialize(&db, empty_family(), account).await;

    let holdings: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM holdings WHERE account_id = $1")
        .bind(account)
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(0, holdings);
    assert_eq!(dec!(7000), cash_and_balance(&db, account).await.0);
}

/// Sure: "the trade fallback purges a leftover calculated row for a security with no trades"
#[tokio::test]
async fn the_trade_fallback_purges_a_leftover_calculated_row_for_a_security_with_no_trades() {
    let db = fixture_db().await;
    let (account, _) = linked_account_with_trade(&db).await;
    let stale = create_ticker(&db, "STALEX", "Stale").await;
    create_holding(
        &db,
        account,
        stale,
        days_ago(3),
        dec!(0),
        dec!(10),
        dec!(0),
        "USD",
        None,
    )
    .await;

    materialize(&db, empty_family(), account).await;

    let rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM holdings WHERE account_id = $1 AND security_id = $2",
    )
    .bind(account)
    .bind(stale)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(0, rows);
}

/// Sure: "removing the last trade clears the derived position and resets cash to the provider's balance"
#[tokio::test]
async fn removing_the_last_trade_clears_the_derived_position_and_resets_cash_to_the_provider_s_balance()
 {
    let db = fixture_db().await;
    let (account, security) = linked_account_with_trade(&db).await;
    materialize(&db, empty_family(), account).await;
    assert_eq!(dec!(9600), cash_and_balance(&db, account).await.0);

    delete_trades(&db, account).await;
    materialize(&db, empty_family(), account).await;

    assert_eq!(None, current_qty(&db, account, security).await);
    assert_eq!(
        (dec!(10000), dec!(10000)),
        cash_and_balance(&db, account).await
    );
}

/// Sure: "removing the trades of a closed position resets cash to the provider's balance"
#[tokio::test]
async fn removing_the_trades_of_a_closed_position_resets_cash_to_the_provider_s_balance() {
    let db = fixture_db().await;
    let (account, security) = linked_account_with_trade(&db).await;
    create_trade(&db, account, security, dec!(-2), today(), dec!(210)).await;
    materialize(&db, empty_family(), account).await;
    assert_eq!(
        None,
        current_qty(&db, account, security).await,
        "the position is closed"
    );
    assert_ne!(
        dec!(10000),
        cash_and_balance(&db, account).await.0,
        "the fallback wrote a trade-adjusted cash figure"
    );

    delete_trades(&db, account).await;
    materialize(&db, empty_family(), account).await;

    let derived: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM holdings WHERE account_id = $1 AND account_provider_id IS NULL",
    )
    .bind(account)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(0, derived);
    assert_eq!(dec!(10000), cash_and_balance(&db, account).await.0);
}

/// Sure: "a sell without its buy leaves the account as it was, with no negative position"
#[tokio::test]
async fn a_sell_without_its_buy_leaves_the_account_as_it_was_with_no_negative_position() {
    let db = fixture_db().await;
    let account = linked_investment_account(&db).await;
    let security = create_ticker(&db, "SOLDX", "Sold").await;
    price_run(&db, security, 5, dec!(200), dec!(200)).await;
    create_trade(&db, account, security, dec!(-2), days_ago(3), dec!(200)).await;
    current_anchor(&db, account, days_ago(1), dec!(10000)).await;

    materialize(&db, empty_family(), account).await;

    assert_eq!(
        0,
        negative_rows(&db, account).await,
        "no negative position is stored"
    );
    assert_eq!(dec!(10000), cash_and_balance(&db, account).await.0);
}

/// Sure: "a sell before a later buy leaves the account as it was"
#[tokio::test]
async fn a_sell_before_a_later_buy_leaves_the_account_as_it_was() {
    let db = fixture_db().await;
    let account = linked_investment_account(&db).await;
    let security = create_ticker(&db, "DIPX", "Dip").await;
    price_run(&db, security, 6, dec!(200), dec!(200)).await;
    create_trade(&db, account, security, dec!(-2), days_ago(5), dec!(200)).await;
    create_trade(&db, account, security, dec!(3), days_ago(3), dec!(200)).await;
    current_anchor(&db, account, days_ago(1), dec!(10000)).await;

    materialize(&db, empty_family(), account).await;

    assert_eq!(
        None,
        current_qty(&db, account, security).await,
        "the fallback would show one share"
    );
    assert_eq!(dec!(10000), cash_and_balance(&db, account).await.0);
}

/// Sure: "trade history that becomes incomplete clears the derived position and its cash"
#[tokio::test]
async fn trade_history_that_becomes_incomplete_clears_the_derived_position_and_its_cash() {
    let db = fixture_db().await;
    let (account, security) = linked_account_with_trade(&db).await;
    materialize(&db, empty_family(), account).await;
    assert_eq!(Some(dec!(2)), current_qty(&db, account, security).await);
    assert_eq!(dec!(9600), cash_and_balance(&db, account).await.0);

    create_trade(&db, account, security, dec!(-5), days_ago(5), dec!(200)).await;
    materialize(&db, empty_family(), account).await;

    assert_eq!(None, current_qty(&db, account, security).await);
    assert_eq!(0, negative_rows(&db, account).await);
    assert_eq!(dec!(10000), cash_and_balance(&db, account).await.0);
}

/// Sure: "an account the fallback stands aside for keeps the provider's cash across syncs"
#[tokio::test]
async fn an_account_the_fallback_stands_aside_for_keeps_the_provider_s_cash_across_syncs() {
    let db = fixture_db().await;
    let account = linked_investment_account(&db).await;
    sqlx::query("UPDATE accounts SET cash_balance = 7000 WHERE id = $1")
        .bind(account)
        .execute(&*db)
        .await
        .unwrap();
    let security = create_ticker(&db, "KEEPX", "Keep").await;
    price_run(&db, security, 5, dec!(200), dec!(200)).await;
    create_trade(&db, account, security, dec!(-2), days_ago(3), dec!(200)).await;
    current_anchor(&db, account, days_ago(1), dec!(10000)).await;

    for _ in 0..2 {
        materialize(&db, empty_family(), account).await;
    }

    let own_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM holdings WHERE account_id = $1 AND account_provider_id IS NULL",
    )
    .bind(account)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert!(own_rows > 0, "the reverse path wrote its own rows");
    assert_eq!(dec!(7000), cash_and_balance(&db, account).await.0);
}

/// Sure: "a security with incomplete trade history does not stop another building from trades"
#[tokio::test]
async fn a_security_with_incomplete_trade_history_does_not_stop_another_building_from_trades() {
    let db = fixture_db().await;
    let (account, security) = linked_account_with_trade(&db).await;
    let sold = create_ticker(&db, "SOLDY", "Sold").await;
    price_run(&db, sold, 5, dec!(50), dec!(50)).await;
    create_trade(&db, account, sold, dec!(-4), days_ago(3), dec!(50)).await;

    materialize(&db, empty_family(), account).await;

    assert_eq!(
        Some(dec!(2)),
        current_qty(&db, account, security).await,
        "the complete security keeps its position"
    );
    assert_eq!(None, current_qty(&db, account, sold).await);
    assert_eq!(0, negative_rows(&db, account).await);
    assert_eq!(
        (dec!(9600), dec!(10000)),
        cash_and_balance(&db, account).await
    );
}

/// Sure: "a security that becomes incomplete clears only its own derived position"
#[tokio::test]
async fn a_security_that_becomes_incomplete_clears_only_its_own_derived_position() {
    let db = fixture_db().await;
    let (account, security) = linked_account_with_trade(&db).await;
    let other = create_ticker(&db, "OTHX", "Other").await;
    price_run(&db, other, 5, dec!(50), dec!(50)).await;
    create_trade(&db, account, other, dec!(4), days_ago(4), dec!(50)).await;
    materialize(&db, empty_family(), account).await;
    assert_eq!(Some(dec!(4)), current_qty(&db, account, other).await);
    assert_eq!(
        dec!(10000) - dec!(2) * dec!(200) - dec!(4) * dec!(50),
        cash_and_balance(&db, account).await.0
    );

    create_trade(&db, account, other, dec!(-10), days_ago(5), dec!(50)).await;
    materialize(&db, empty_family(), account).await;

    assert_eq!(None, current_qty(&db, account, other).await);
    assert_eq!(Some(dec!(2)), current_qty(&db, account, security).await);
    assert_eq!(dec!(9600), cash_and_balance(&db, account).await.0);
}

/// Sure: "the trade fallback stores the lots of the trades it builds from"
#[tokio::test]
async fn the_trade_fallback_stores_the_lots_of_the_trades_it_builds_from() {
    let db = fixture_db().await;
    let (account, security) = linked_account_with_trade(&db).await;

    materialize(&db, empty_family(), account).await;

    let lots: Vec<(Decimal, Option<Uuid>)> = sqlx::query_as(
        "SELECT qty, source_entry_id FROM holding_lots WHERE account_id = $1 AND security_id = $2",
    )
    .bind(account)
    .bind(security)
    .fetch_all(&*db)
    .await
    .unwrap();
    assert_eq!(1, lots.len());
    assert_eq!(dec!(2), lots[0].0);
    assert!(lots[0].1.is_some());
}
