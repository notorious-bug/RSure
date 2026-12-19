//! Port of the tests of test/models/investment_statement_test.rb that waited for WS-24's
//! trade-history cost replay and holdings materializer: the statement reads a holding's average
//! cost from its trades when the row stores none, and the negative-position issues come from
//! holdings the forward materializer built.

mod common;

use analytics::investment_statement::InvestmentStatement;
use analytics::investment_statement::data_quality::{
    DataQualityIssue, DataQualityKind, IssueDetail, NegativePosition,
};
use analytics::scope::FamilyScope;
use common::*;
use feat_investments::engine::materializer::{self, Strategy};
use kernel::db::Db;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// `InvestmentStatement.new(@family)`, with the investments crate's cost fallback installed as the
/// app installs it at start-up.
async fn statement(db: &Db) -> InvestmentStatement {
    feat_investments::install_statement_cost_fallback();
    let scope = FamilyScope::load(db, empty_family(), today())
        .await
        .unwrap();
    InvestmentStatement::new(db.clone(), scope)
}

/// `create_investment_account(balance: 5000)`.
async fn new_account(db: &Db) -> Uuid {
    create_account(db, empty_family(), "Brokerage", "USD", 5000).await
}

/// `Holding.create!(..., cost_basis:, cost_basis_locked:)` in USD.
async fn holding(
    db: &Db,
    account: Uuid,
    security: Uuid,
    qty: Decimal,
    cost_basis: Option<Decimal>,
    locked: bool,
) {
    let price = dec!(10);
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, \
           cost_basis, cost_basis_locked, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'USD', $7, $8, now(), now())",
    )
    .bind(account)
    .bind(security)
    .bind(today())
    .bind(qty)
    .bind(price)
    .bind(qty * price)
    .bind(cost_basis)
    .bind(locked)
    .execute(db)
    .await
    .unwrap();
}

fn tickers(issues: &[DataQualityIssue], kind: DataQualityKind) -> Vec<String> {
    issues
        .iter()
        .filter(|issue| issue.kind == kind)
        .map(|issue| issue.security.ticker.clone())
        .collect()
}

async fn materialize_forward(db: &Db, account: Uuid) {
    materializer::materialize_holdings(db, account, Strategy::Forward, today(), None)
        .await
        .unwrap();
}

/// Sure: test/models/investment_statement_test.rb: "data_quality_issues flags missing cost basis,
/// stale prices and unhealthy providers"
#[tokio::test]
async fn data_quality_issues_flags_missing_cost_basis_stale_prices_and_unhealthy_providers() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let as_of = today();
    let fresh = create_security(&db, "FRESH", "Fresh", "XNAS").await;
    let stale = create_security(&db, "STALE", "Stale", "XNAS").await;
    let unpriced = create_security(&db, "NOPX", "Unpriced", "XNAS").await;
    let moved = create_security(&db, "MOVED", "Moved in", "XNAS").await;
    let offline = create_security(&db, "OFFL", "Offline", "XNAS").await;
    sqlx::query("UPDATE securities SET offline = true WHERE id = $1")
        .bind(offline)
        .execute(&*db)
        .await
        .unwrap();
    create_price(&db, fresh, days_ago(2), dec!(10), "USD").await;
    create_price(&db, stale, days_ago(6), dec!(10), "USD").await;
    create_price(&db, offline, as_of, dec!(10), "USD").await;
    create_price(&db, moved, as_of, dec!(10), "USD").await;

    // fresh: stored basis. stale: no stored basis but a buy trade computes one. unpriced: nothing.
    // moved: a buy plus a Transfer, which makes the cost unknown by the replay's rule.
    holding(&db, account, fresh, dec!(1), Some(dec!(8)), true).await;
    holding(&db, account, stale, dec!(1), None, false).await;
    create_trade(&db, account, stale, dec!(1), days_ago(10), dec!(9)).await;
    holding(&db, account, unpriced, dec!(1), None, false).await;
    holding(&db, account, moved, dec!(2), None, false).await;
    create_trade(&db, account, moved, dec!(1), days_ago(10), dec!(9)).await;
    create_movement(&db, account, moved, dec!(1), days_ago(9)).await;
    holding(&db, account, offline, dec!(1), Some(dec!(8)), true).await;
    let cash = create_security(&db, "USD", "Cash", "XNAS").await;
    sqlx::query("UPDATE securities SET kind = 'cash' WHERE id = $1")
        .bind(cash)
        .execute(&*db)
        .await
        .unwrap();
    holding(&db, account, cash, dec!(100), None, false).await;

    let issues = statement(&db)
        .await
        .data_quality_issues(as_of)
        .await
        .unwrap();

    assert_eq!(
        tickers(&issues, DataQualityKind::MissingCostBasis),
        ["MOVED", "NOPX"],
        "a buy trade means the basis is computable (STALE is not flagged); a Transfer makes it unknown (MOVED is)"
    );
    assert_eq!(
        tickers(&issues, DataQualityKind::StalePrice),
        ["NOPX", "STALE"]
    );
    assert!(tickers(&issues, DataQualityKind::Provider).contains(&"OFFL".to_string()));
    assert!(issues.iter().all(|issue| issue.security.ticker != "USD"));
    let stale_issue = issues
        .iter()
        .find(|i| i.kind == DataQualityKind::StalePrice && i.security.id == stale)
        .unwrap();
    assert_eq!(
        stale_issue.detail,
        IssueDetail::LastQuote(Some(days_ago(6)))
    );
}

/// Added, not from Sure: `Position#avg_cost` is the trade-replay figure for a holding with no
/// stored basis, and the stored figure wins when there is one.
#[tokio::test]
async fn a_holding_without_a_stored_basis_takes_its_average_cost_from_its_trades() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let replayed = create_security(&db, "REPL", "Replayed", "XNAS").await;
    let stored = create_security(&db, "STOR", "Stored", "XNAS").await;
    create_price(&db, replayed, today(), dec!(10), "USD").await;
    create_price(&db, stored, today(), dec!(10), "USD").await;
    holding(&db, account, replayed, dec!(2), None, false).await;
    create_trade(&db, account, replayed, dec!(1), days_ago(10), dec!(8)).await;
    create_trade(&db, account, replayed, dec!(1), days_ago(5), dec!(10)).await;
    holding(&db, account, stored, dec!(1), Some(dec!(7)), true).await;
    create_trade(&db, account, stored, dec!(1), days_ago(10), dec!(9)).await;

    let positions = statement(&db).await.current_holdings().await.unwrap();
    let avg = |ticker: &str| {
        positions
            .iter()
            .find(|p| p.security.ticker == ticker)
            .and_then(|p| p.avg_cost())
    };

    assert_eq!(avg("REPL"), Some(dec!(9)));
    assert_eq!(avg("STOR"), Some(dec!(7)));
}

/// Sure: test/models/investment_statement_test.rb: "data_quality_issues flags a position that went
/// below zero, with its account"
#[tokio::test]
async fn data_quality_issues_flags_a_position_that_went_below_zero_with_its_account() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let security = create_security(&db, "NEG", "Negative", "XNAS").await;
    create_trade(&db, account, security, dec!(-3), days_ago(3), dec!(10)).await;
    materialize_forward(&db, account).await;

    let issues = statement(&db)
        .await
        .data_quality_issues(today())
        .await
        .unwrap();
    let issue = issues
        .iter()
        .find(|i| i.kind == DataQualityKind::NegativePosition)
        .unwrap();

    assert_eq!(
        (issue.security.id, issue.account_id),
        (security, Some(account))
    );
    assert_eq!(
        issue.detail,
        IssueDetail::NegativePosition(NegativePosition {
            first_date: days_ago(3),
            lowest_qty: dec!(-3),
        })
    );
}

/// Sure: test/models/investment_statement_test.rb: "data_quality_issues still flags a negative
/// position that later recovered"
#[tokio::test]
async fn data_quality_issues_still_flags_a_negative_position_that_later_recovered() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let security = create_security(&db, "NEG", "Negative", "XNAS").await;
    create_trade(&db, account, security, dec!(-3), days_ago(5), dec!(10)).await;
    create_trade(&db, account, security, dec!(5), days_ago(2), dec!(10)).await;
    materialize_forward(&db, account).await;
    let statement = statement(&db).await;
    let positions = statement.current_holdings().await.unwrap();
    assert_eq!(
        positions
            .iter()
            .filter(|p| p.security.id == security)
            .map(|p| p.holding.qty)
            .collect::<Vec<_>>(),
        [dec!(2)]
    );

    let issues = statement.data_quality_issues(today()).await.unwrap();
    let negative: Vec<(Uuid, Decimal)> = issues
        .iter()
        .filter_map(|i| match &i.detail {
            IssueDetail::NegativePosition(n) => Some((i.security.id, n.lowest_qty)),
            _ => None,
        })
        .collect();

    assert_eq!(negative, [(security, dec!(-3))]);
}

/// Sure: test/models/investment_statement_test.rb: "data_quality_issues flags a negative position
/// with no holding left today"
#[tokio::test]
async fn data_quality_issues_flags_a_negative_position_with_no_holding_left_today() {
    let db = fixture_db().await;
    let account = new_account(&db).await;
    let security = create_security(&db, "NEG", "Negative", "XNAS").await;
    create_trade(&db, account, security, dec!(-3), days_ago(5), dec!(10)).await;
    create_trade(&db, account, security, dec!(3), days_ago(2), dec!(10)).await;
    materialize_forward(&db, account).await;
    let statement = statement(&db).await;
    assert!(statement.current_holdings().await.unwrap().is_empty());

    let issues = statement.data_quality_issues(today()).await.unwrap();

    assert_eq!(
        issues
            .iter()
            .map(|i| (i.kind, i.security.id))
            .collect::<Vec<_>>(),
        [(DataQualityKind::NegativePosition, security)]
    );
}
