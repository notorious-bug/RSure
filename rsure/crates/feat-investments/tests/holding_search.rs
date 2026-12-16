//! Port of test/models/holding/search_test.rb. The scope is the accounts the caller may see; each
//! test keeps Sure's setup, values and assertions, in Sure's order. A `.where` chained after a
//! search is applied to the search's rows.

mod common;

use chrono::NaiveDate;
use common::*;
use feat_investments::engine::holding_search::HoldingSearch;
use kernel::db::Db;
use kernel::test_support::{TestDb, identify};
use uuid::Uuid;

struct Setup {
    db: TestDb,
    account: Uuid,
    other_account: Uuid,
    scope: Vec<Uuid>,
    old: Uuid,
    mid: Uuid,
    elsewhere: Uuid,
}

/// Inserts a holding and returns its id (`Holding.create!`).
async fn insert_holding(
    db: &Db,
    account_id: Uuid,
    security_id: Uuid,
    date: NaiveDate,
    price: &str,
) -> Uuid {
    let price: rust_decimal::Decimal = price.parse().unwrap();
    sqlx::query_scalar(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, created_at, updated_at) \
         VALUES ($1, $2, $3, 1, $4, $4, 'USD', now(), now()) RETURNING id",
    )
    .bind(account_id)
    .bind(security_id)
    .bind(date)
    .bind(price)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `setup`: two accounts of the fixtures in scope, and three holdings.
async fn setup() -> Setup {
    let db = fixture_db().await;
    let account = identify("investment");
    let other_account = identify("crypto");
    let msft = identify("msft");
    let aapl = identify("aapl");
    let old = insert_holding(
        &db,
        account,
        msft,
        NaiveDate::from_ymd_opt(2024, 1, 10).unwrap(),
        "10",
    )
    .await;
    let mid = insert_holding(
        &db,
        account,
        aapl,
        NaiveDate::from_ymd_opt(2024, 1, 20).unwrap(),
        "10",
    )
    .await;
    let elsewhere = insert_holding(
        &db,
        other_account,
        aapl,
        NaiveDate::from_ymd_opt(2024, 1, 20).unwrap(),
        "10",
    )
    .await;
    Setup {
        db,
        account,
        other_account,
        scope: vec![account, other_account],
        old,
        mid,
        elsewhere,
    }
}

fn jan(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 1, day).unwrap()
}

/// `Holding.where(account_id: scope)`, the relation the search narrows.
async fn scope_ids(db: &Db, scope: &[Uuid]) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT id FROM holdings WHERE account_id = ANY($1)")
        .bind(scope)
        .fetch_all(db)
        .await
        .unwrap()
}

/// `holdings_scope.to_a` as ids.
async fn rows(db: &Db, search: &HoldingSearch, scope: &[Uuid]) -> Vec<Uuid> {
    search
        .holdings(db, scope)
        .await
        .unwrap()
        .into_iter()
        .map(|holding| holding.id)
        .collect()
}

/// Sure: test/models/holding/search_test.rb: "with no filters returns the scope it is given"
#[tokio::test]
async fn with_no_filters_returns_the_scope_it_is_given() {
    let s = setup().await;
    let mut expected = scope_ids(&s.db, &s.scope).await;
    expected.sort();
    let mut found = rows(&s.db, &HoldingSearch::default(), &s.scope).await;
    found.sort();

    assert_eq!(expected, found);
}

/// Sure: test/models/holding/search_test.rb: "filters by account_id and by account_ids, intersecting both"
#[tokio::test]
async fn filters_by_account_id_and_by_account_ids_intersecting_both() {
    let s = setup().await;
    let by_account = HoldingSearch {
        account_id: Some(s.other_account),
        ..Default::default()
    };
    let by_account_ids = HoldingSearch {
        account_ids: Some(vec![s.account]),
        ..Default::default()
    };
    let both = HoldingSearch {
        account_id: Some(s.other_account),
        account_ids: Some(vec![s.account]),
        ..Default::default()
    };

    assert_eq!(
        vec![s.elsewhere],
        on(&s.db, &by_account, &s.scope, jan(20)).await
    );
    assert_eq!(
        vec![s.mid],
        on(&s.db, &by_account_ids, &s.scope, jan(20)).await
    );
    assert!(rows(&s.db, &both, &s.scope).await.is_empty());
}

/// Sure: test/models/holding/search_test.rb: "filters by security"
#[tokio::test]
async fn filters_by_security() {
    let s = setup().await;
    let search = HoldingSearch {
        security_id: Some(identify("msft")),
        ..Default::default()
    };

    assert_eq!(vec![s.old], rows(&s.db, &search, &s.scope).await);
}

/// Sure: test/models/holding/search_test.rb: "filters by exact date and by an inclusive date range"
#[tokio::test]
async fn filters_by_exact_date_and_by_an_inclusive_date_range() {
    let s = setup().await;
    let january = HoldingSearch {
        start_date: Some(jan(10)),
        end_date: Some(jan(20)),
        ..Default::default()
    };

    let mut exact = rows(
        &s.db,
        &HoldingSearch {
            date: Some(jan(20)),
            ..Default::default()
        },
        &s.scope,
    )
    .await;
    exact.sort();
    let mut expected_exact = vec![s.mid, s.elsewhere];
    expected_exact.sort();
    assert_eq!(expected_exact, exact);

    let mut all_january = rows(&s.db, &january, &s.scope).await;
    all_january.sort();
    let mut expected_january = vec![s.old, s.mid, s.elsewhere];
    expected_january.sort();
    assert_eq!(expected_january, all_january);

    let before_the_20th = HoldingSearch {
        end_date: Some(jan(19)),
        ..Default::default()
    };
    assert_eq!(
        vec![s.old],
        on_account(&s.db, &before_the_20th, &s.scope, s.account).await
    );
}

/// Sure: test/models/holding/search_test.rb: "never reaches holdings outside the scope it is given"
#[tokio::test]
async fn never_reaches_holdings_outside_the_scope_it_is_given() {
    let s = setup().await;
    let outside: Uuid = match sqlx::query_scalar(
        "SELECT id FROM holdings WHERE account_id <> ALL($1) ORDER BY id LIMIT 1",
    )
    .bind(&s.scope)
    .fetch_optional(&*s.db)
    .await
    .unwrap()
    {
        Some(id) => id,
        None => {
            insert_holding(
                &s.db,
                identify("depository"),
                identify("aapl"),
                jan(20),
                "1",
            )
            .await
        }
    };
    let outside_account: Uuid = sqlx::query_scalar("SELECT account_id FROM holdings WHERE id = $1")
        .bind(outside)
        .fetch_one(&*s.db)
        .await
        .unwrap();

    let search = HoldingSearch {
        account_id: Some(outside_account),
        ..Default::default()
    };

    assert!(!rows(&s.db, &search, &s.scope).await.contains(&outside));
}

/// `search.holdings_scope.where(date:)`: the search's rows on one date.
async fn on(db: &Db, search: &HoldingSearch, scope: &[Uuid], date: NaiveDate) -> Vec<Uuid> {
    let mut found: Vec<(Uuid, NaiveDate)> = search
        .holdings(db, scope)
        .await
        .unwrap()
        .into_iter()
        .map(|holding| (holding.id, holding.date))
        .collect();
    found.retain(|(_, d)| *d == date);
    found.into_iter().map(|(id, _)| id).collect()
}

/// `search.holdings_scope.where(account_id:)`: the search's rows of one account.
async fn on_account(
    db: &Db,
    search: &HoldingSearch,
    scope: &[Uuid],
    account_id: Uuid,
) -> Vec<Uuid> {
    let mut found: Vec<(Uuid, Uuid)> = search
        .holdings(db, scope)
        .await
        .unwrap()
        .into_iter()
        .map(|holding| (holding.id, holding.account_id))
        .collect();
    found.retain(|(_, account)| *account == account_id);
    found.into_iter().map(|(id, _)| id).collect()
}
