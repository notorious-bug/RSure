//! Port of test/models/trade/search_test.rb. The dates are June 2024 (`trade_support::d`) where
//! Sure's are January 2024: only their order and the ranges between them are compared.

mod common;
mod trade_support;

use feat_investments::trade::search::TradeSearch;
use rust_decimal_macros::dec;
use trade_support::*;
use uuid::Uuid;

struct Fixture {
    account: Uuid,
    other_account: Uuid,
    scope: Vec<Uuid>,
    early: Uuid,
    late: Uuid,
    elsewhere: Uuid,
}

/// Sure: `@scope = Trade.with_entry.where(entries: { account_id: [ @account.id, @other_account.id ] })`,
/// then `create_trade(@account, 2024-01-10)`, `create_trade(@account, 2024-01-20)` and
/// `create_trade(@other_account, 2024-01-20)`, each a 1-unit buy at 100.
async fn build(db: &kernel::db::Db) -> Fixture {
    let account = setup_account(db, "Investment", "USD", "fifo").await;
    let other_account = setup_account(db, "Crypto", "USD", "fifo").await;
    let security = priced(db, "AAPL", dec!(100)).await;
    let early = trade(db, account, security, dec!(1), dec!(100), 10).await;
    let late = trade(db, account, security, dec!(1), dec!(100), 20).await;
    let elsewhere = trade(db, other_account, security, dec!(1), dec!(100), 20).await;
    Fixture {
        account,
        other_account,
        scope: vec![early, late, elsewhere],
        early,
        late,
        elsewhere,
    }
}

/// Sure: test/models/trade/search_test.rb: "with no filters returns the scope it is given"
#[tokio::test]
async fn with_no_filters_returns_the_scope_it_is_given() {
    let db = fixture_db().await;
    let f = build(&db).await;

    let found = TradeSearch::default()
        .trades_scope(&db, &f.scope)
        .await
        .unwrap();

    let mut expected = f.scope.clone();
    expected.sort();
    assert_eq!(found, expected);
}

/// Sure: test/models/trade/search_test.rb: "filters by account_id and by account_ids, intersecting both"
#[tokio::test]
async fn filters_by_account_id_and_by_account_ids_intersecting_both() {
    let db = fixture_db().await;
    let f = build(&db).await;
    let search = |account_id: Option<Uuid>, account_ids: Option<Vec<Uuid>>| TradeSearch {
        account_id,
        account_ids,
        ..TradeSearch::default()
    };

    let by_id = search(Some(f.other_account), None)
        .trades_scope(&db, &f.scope)
        .await
        .unwrap();
    assert_eq!(by_id, vec![f.elsewhere]);

    let by_ids = search(None, Some(vec![f.account]))
        .trades_scope(&db, &f.scope)
        .await
        .unwrap();
    assert!(by_ids.contains(&f.late));
    assert!(!by_ids.contains(&f.elsewhere));

    let both = search(Some(f.other_account), Some(vec![f.account]))
        .trades_scope(&db, &f.scope)
        .await
        .unwrap();
    assert!(both.is_empty());
}

/// Sure: test/models/trade/search_test.rb: "filters by an inclusive date range on the entry date"
#[tokio::test]
async fn filters_by_an_inclusive_date_range_on_the_entry_date() {
    let db = fixture_db().await;
    let f = build(&db).await;

    let range = TradeSearch {
        start_date: Some(d(10)),
        end_date: Some(d(19)),
        ..TradeSearch::default()
    }
    .trades_scope(&db, &f.scope)
    .await
    .unwrap();
    assert_eq!(range, vec![f.early]);

    let from_late = TradeSearch {
        start_date: Some(d(20)),
        ..TradeSearch::default()
    }
    .trades_scope(&db, &f.scope)
    .await
    .unwrap();
    assert!(from_late.contains(&f.late));
    assert!(from_late.contains(&f.elsewhere));
    assert!(!from_late.contains(&f.early));
}
