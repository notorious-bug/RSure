//! Port of Sure's `test/models/transfer/search_test.rb`.

// `TestDb` derefs to `Db`; sqlx's generic executors need the `Db` itself.
#![allow(clippy::explicit_auto_deref)]

mod common;

use chrono::NaiveDate;
use common::*;
use feat_transfers::model;
use feat_transfers::search::{Search, Table};
use kernel::db::Db;
use kernel::models::TransferStatus;
use rust_decimal::Decimal;
use uuid::Uuid;

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("a valid date")
}

/// Sure's `create_transfer` helper: legs of 100 and a transfer joining them. Returns the
/// transfer id.
async fn create_transfer(
    db: &Db,
    from: Uuid,
    to: Uuid,
    date: NaiveDate,
    inflow_date: NaiveDate,
    status: TransferStatus,
) -> Uuid {
    let outflow = leg(db, from, Decimal::from(100), date, "funds_movement").await;
    let inflow = leg(db, to, Decimal::from(-100), inflow_date, "funds_movement").await;
    let mut tx = db.begin().await.unwrap();
    let transfer = model::create(&mut tx, inflow, outflow, status, Decimal::from(100))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    transfer.id
}

async fn create_account(db: &Db, name: &str) -> Uuid {
    new_account(db, dylan_family(), name, "Depository").await
}

struct Fixture {
    db: kernel::test_support::TestDb,
    checking: Uuid,
    savings: Uuid,
    brokerage: Uuid,
    january: Uuid,
    february: Uuid,
}

async fn fixture() -> Fixture {
    let db = fixture_db().await;
    let checking = create_account(&db, "Search Checking").await;
    let savings = create_account(&db, "Search Savings").await;
    let brokerage = create_account(&db, "Search Brokerage").await;
    let january = create_transfer(
        &db,
        checking,
        savings,
        date(2024, 1, 15),
        date(2024, 1, 15),
        TransferStatus::Confirmed,
    )
    .await;
    let february = create_transfer(
        &db,
        savings,
        brokerage,
        date(2024, 2, 10),
        date(2024, 2, 10),
        TransferStatus::Pending,
    )
    .await;
    Fixture {
        db,
        checking,
        savings,
        brokerage,
        january,
        february,
    }
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort();
    ids
}

#[tokio::test]
async fn without_filters_returns_the_scope_it_is_given() {
    let f = fixture().await;
    let scope = [f.january, f.february];

    let found = Search::default()
        .ids(&*f.db, Table::Transfers, &scope)
        .await
        .unwrap();

    assert_eq!(sorted(found), sorted(scope.to_vec()));
}

#[tokio::test]
async fn filters_by_status() {
    let f = fixture().await;
    let scope = [f.january, f.february];

    let confirmed = Search {
        status: Some(TransferStatus::Confirmed),
        ..Search::default()
    };
    let pending = Search {
        status: Some(TransferStatus::Pending),
        ..Search::default()
    };

    assert_eq!(
        confirmed
            .ids(&*f.db, Table::Transfers, &scope)
            .await
            .unwrap(),
        vec![f.january]
    );
    assert_eq!(
        pending.ids(&*f.db, Table::Transfers, &scope).await.unwrap(),
        vec![f.february]
    );
}

#[tokio::test]
async fn filters_by_an_account_on_either_leg() {
    let f = fixture().await;
    let scope = [f.january, f.february];

    let by_checking = Search {
        account_id: Some(f.checking),
        ..Search::default()
    };
    let by_brokerage = Search {
        account_id: Some(f.brokerage),
        ..Search::default()
    };
    let by_savings = Search {
        account_id: Some(f.savings),
        ..Search::default()
    };

    assert_eq!(
        by_checking
            .ids(&*f.db, Table::Transfers, &scope)
            .await
            .unwrap(),
        vec![f.january]
    );
    assert_eq!(
        by_brokerage
            .ids(&*f.db, Table::Transfers, &scope)
            .await
            .unwrap(),
        vec![f.february]
    );
    assert_eq!(
        sorted(
            by_savings
                .ids(&*f.db, Table::Transfers, &scope)
                .await
                .unwrap()
        ),
        sorted(vec![f.february, f.january])
    );
}

#[tokio::test]
async fn filters_by_dates_on_either_leg_inclusive() {
    let f = fixture().await;
    let partial = create_transfer(
        &*f.db,
        f.checking,
        f.brokerage,
        date(2024, 2, 10),
        date(2024, 2, 12),
        TransferStatus::Pending,
    )
    .await;
    let scope = [f.january, f.february, partial];

    let on_tenth = Search {
        start_date: Some(date(2024, 2, 10)),
        end_date: Some(date(2024, 2, 10)),
        ..Search::default()
    };
    assert_eq!(
        sorted(
            on_tenth
                .ids(&*f.db, Table::Transfers, &scope)
                .await
                .unwrap()
        ),
        sorted(vec![f.february, partial])
    );

    let on_twelfth = Search {
        start_date: Some(date(2024, 2, 12)),
        ..Search::default()
    };
    assert_eq!(
        on_twelfth
            .ids(&*f.db, Table::Transfers, &scope)
            .await
            .unwrap(),
        vec![partial]
    );

    let until_january = Search {
        end_date: Some(date(2024, 1, 15)),
        ..Search::default()
    };
    assert_eq!(
        until_january
            .ids(&*f.db, Table::Transfers, &scope)
            .await
            .unwrap(),
        vec![f.january]
    );
}

#[tokio::test]
async fn combines_account_and_date_filters() {
    let f = fixture().await;
    let scope = [f.january, f.february];

    let savings_from_february = Search {
        account_id: Some(f.savings),
        start_date: Some(date(2024, 2, 1)),
        ..Search::default()
    };
    let checking_from_february = Search {
        account_id: Some(f.checking),
        start_date: Some(date(2024, 2, 1)),
        ..Search::default()
    };

    assert_eq!(
        savings_from_february
            .ids(&*f.db, Table::Transfers, &scope)
            .await
            .unwrap(),
        vec![f.february]
    );
    assert!(
        checking_from_february
            .ids(&*f.db, Table::Transfers, &scope)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn filters_rejected_transfers_the_same_way() {
    let f = fixture().await;
    let rejected_outflow = leg(
        &*f.db,
        f.checking,
        Decimal::from(30),
        date(2024, 3, 1),
        "funds_movement",
    )
    .await;
    let rejected_inflow = leg(
        &*f.db,
        f.brokerage,
        Decimal::from(-30),
        date(2024, 3, 1),
        "funds_movement",
    )
    .await;
    let rejected: Uuid = sqlx::query_scalar(
        "INSERT INTO rejected_transfers (inflow_transaction_id, outflow_transaction_id, created_at, updated_at) \
         VALUES ($1, $2, now(), now()) RETURNING id",
    )
    .bind(rejected_inflow)
    .bind(rejected_outflow)
    .fetch_one(&*f.db)
    .await
    .unwrap();
    let scope = [rejected];

    let to_brokerage = Search {
        account_id: Some(f.brokerage),
        start_date: Some(date(2024, 3, 1)),
        ..Search::default()
    };
    let to_savings = Search {
        account_id: Some(f.savings),
        ..Search::default()
    };

    assert_eq!(
        to_brokerage
            .ids(&*f.db, Table::RejectedTransfers, &scope)
            .await
            .unwrap(),
        vec![rejected]
    );
    assert!(
        to_savings
            .ids(&*f.db, Table::RejectedTransfers, &scope)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn never_widens_the_scope_it_is_given() {
    let f = fixture().await;
    let narrowed = [f.january];

    let by_brokerage = Search {
        account_id: Some(f.brokerage),
        ..Search::default()
    };
    let from_february = Search {
        start_date: Some(date(2024, 2, 1)),
        ..Search::default()
    };

    assert!(
        by_brokerage
            .ids(&*f.db, Table::Transfers, &narrowed)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        from_february
            .ids(&*f.db, Table::Transfers, &narrowed)
            .await
            .unwrap()
            .is_empty()
    );
}

// A free-standing entries subquery read every family's legs in the range.
#[tokio::test]
async fn looks_up_only_the_legs_of_the_transfers_in_its_scope() {
    let f = fixture().await;
    let search = Search {
        account_id: Some(f.checking),
        start_date: Some(date(2024, 1, 1)),
        ..Search::default()
    };

    let sql = search.to_sql(Table::Transfers);

    assert_eq!(sql.matches("EXISTS (SELECT").count(), 2, "{sql}");
    assert_eq!(
        sql.matches(r#""entries"."entryable_id" IN ("transfers"."inflow_transaction_id", "transfers"."outflow_transaction_id")"#)
            .count(),
        2,
        "{sql}"
    );
    assert!(
        !sql.contains(r#""inflow_transaction_id" IN (SELECT"#),
        "{sql}"
    );
}
