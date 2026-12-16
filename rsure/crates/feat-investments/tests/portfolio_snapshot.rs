//! Port of test/models/holding/portfolio_snapshot_test.rb. Each test keeps Sure's setup, values and
//! assertions, in Sure's order. `accounts(:investment)` and `securities(:aapl|:msft)` are the
//! fixture rows, found by the ids Sure's fixture loader derives from their labels.

mod common;

use common::*;
use feat_investments::engine::portfolio_snapshot::PortfolioSnapshot;
use kernel::db::Db;
use kernel::test_support::identify;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `accounts(:investment)`.
fn investment() -> Uuid {
    identify("investment")
}

/// `securities(:aapl)`.
fn aapl() -> Uuid {
    identify("aapl")
}

/// `securities(:msft)`.
fn msft() -> Uuid {
    identify("msft")
}

/// `@account.holdings.destroy_all` and `@account.entries.destroy_all`.
async fn clear(db: &Db, account: Uuid) {
    destroy_account_holdings(db, account).await;
    destroy_account_entries(db, account).await;
}

/// Sure: test/models/holding/portfolio_snapshot_test.rb: "captures the most recent holding quantities for each security"
#[tokio::test]
async fn captures_the_most_recent_holding_quantities_for_each_security() {
    let db = fixture_db().await;
    let account = investment();
    clear(&db, account).await;

    // Create some trades to establish which securities are in the portfolio
    create_trade(&db, account, aapl(), dec!(10), days_ago(5), dec!(100)).await;
    create_trade(&db, account, msft(), dec!(30), days_ago(5), dec!(200)).await;

    // Create holdings for AAPL at different dates
    create_holding(
        &db,
        account,
        aapl(),
        days_ago(3),
        dec!(10),
        dec!(100),
        dec!(1000),
        "USD",
        None,
    )
    .await;
    create_holding(
        &db,
        account,
        aapl(),
        days_ago(1),
        dec!(20),
        dec!(150),
        dec!(3000),
        "USD",
        None,
    )
    .await;

    // Create holdings for MSFT at different dates
    create_holding(
        &db,
        account,
        msft(),
        days_ago(5),
        dec!(30),
        dec!(200),
        dec!(6000),
        "USD",
        None,
    )
    .await;
    create_holding(
        &db,
        account,
        msft(),
        days_ago(2),
        dec!(40),
        dec!(250),
        dec!(10000),
        "USD",
        None,
    )
    .await;

    let snapshot = PortfolioSnapshot::load(&db, account).await.unwrap();

    assert_eq!(2, snapshot.to_h().len());
    assert_eq!(Some(dec!(20)), snapshot.quantity(aapl()));
    assert_eq!(Some(dec!(40)), snapshot.quantity(msft()));
}

/// Sure: test/models/holding/portfolio_snapshot_test.rb: "includes securities from trades with zero quantities when no holdings exist"
#[tokio::test]
async fn includes_securities_from_trades_with_zero_quantities_when_no_holdings_exist() {
    let db = fixture_db().await;
    let account = investment();
    clear(&db, account).await;

    // Create a trade to establish AAPL is in the portfolio
    create_trade(&db, account, aapl(), dec!(10), days_ago(5), dec!(100)).await;

    let snapshot = PortfolioSnapshot::load(&db, account).await.unwrap();

    assert_eq!(1, snapshot.to_h().len());
    assert_eq!(Some(dec!(0)), snapshot.quantity(aapl()));
}

/// Sure: test/models/holding/portfolio_snapshot_test.rb: "prefers the latest provider snapshot over newer calculated holdings"
#[tokio::test]
async fn prefers_the_latest_provider_snapshot_over_newer_calculated_holdings() {
    let db = fixture_db().await;
    let account = investment();
    clear(&db, account).await;

    create_trade(&db, account, aapl(), dec!(10), days_ago(5), dec!(100)).await;
    create_trade(&db, account, msft(), dec!(5), days_ago(5), dec!(200)).await;

    let provider = provider_link(&db, identify("dylan_family"), account).await;

    create_holding(
        &db,
        account,
        aapl(),
        days_ago(1),
        dec!(10),
        dec!(100),
        dec!(1000),
        "USD",
        Some(provider),
    )
    .await;
    create_holding(
        &db,
        account,
        msft(),
        today(),
        dec!(5),
        dec!(200),
        dec!(1000),
        "USD",
        None,
    )
    .await;

    let portfolio = PortfolioSnapshot::load(&db, account).await.unwrap();

    assert_eq!(2, portfolio.to_h().len());
    assert_eq!(Some(dec!(10)), portfolio.quantity(aapl()));
    assert_eq!(Some(dec!(0)), portfolio.quantity(msft()));
}
