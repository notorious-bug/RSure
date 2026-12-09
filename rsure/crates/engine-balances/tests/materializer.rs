#![allow(clippy::too_many_arguments)]
//! Port of Sure's `test/models/balance/materializer_test.rb`.
//!
//! Sure stubs the calculators; here the ledger is built so that the real calculators produce the
//! same rows, so the persistence and purge behavior is tested through the materializer alone.

mod support;

use chrono::NaiveDate;
use engine_balances::calc::Strategy;
use engine_balances::facts::AccountFacts;
use engine_balances::materializer::{Materializer, update_account_info};
use rust_decimal::Decimal;
use std::time::Duration;
use support::*;
use uuid::Uuid;

async fn investment(w: &World, entries: Vec<Ent>) -> Uuid {
    let id = w
        .account(
            "Investment",
            "USD",
            Ledger {
                entries,
                ..Default::default()
            },
        )
        .await;
    w.set_cached_balance(id, 20000, 20000).await;
    id
}

// A sync and a lot edit's restatement both take the account row lock first, so they serialise
// instead of deadlocking on each other's rows.
#[tokio::test]
async fn materializing_takes_the_account_row_lock_before_writing() {
    let w = world().await;
    let account = investment(&w, vec![]).await;

    let mut holder = w.db.begin().await.unwrap();
    sqlx::query("SELECT id FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(account)
        .execute(&mut *holder)
        .await
        .unwrap();

    let db = w.db.clone();
    let materializing = tokio::spawn(async move {
        Materializer::new(account, Strategy::Forward, today())
            .materialize_balances(&db)
            .await
            .unwrap();
    });

    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        !materializing.is_finished(),
        "materialization must wait for the account lock"
    );
    assert_eq!(balance_count(&w, account).await, 0);

    holder.commit().await.unwrap();
    materializing.await.unwrap();
    assert_eq!(balance_count(&w, account).await, 1);
}

#[tokio::test]
async fn syncs_balances() {
    let w = world().await;
    let account = investment(
        &w,
        vec![
            opening_anchor(days_ago(2), 500),
            txn(days_ago(1), -500),
            txn(today(), 0),
        ],
    )
    .await;

    materialize(&w, account, Strategy::Forward, None).await;

    assert_eq!(balance_count(&w, account).await, 3);
    let rows: Vec<(NaiveDate, Decimal, Decimal, Decimal, Decimal, Decimal, i32)> = sqlx::query_as(
        "SELECT date, balance, cash_balance, start_cash_balance, cash_inflows, cash_outflows, flows_factor \
         FROM balances WHERE account_id = $1 AND date >= $2 ORDER BY date",
    )
    .bind(account)
    .bind(days_ago(1))
    .fetch_all(&*w.db)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (days_ago(1), d(1000), d(1000), d(500), d(500), d(0), 1),
            (today(), d(1000), d(1000), d(1000), d(0), d(0), 1),
        ]
    );
    assert_eq!(cached_balance(&w, account).await, (d(1000), d(1000)));
}

#[tokio::test]
async fn incremental_sync_preserves_balances_before_window_start_date_and_purges_only_beyond_calc_end_date()
 {
    let w = world().await;
    let account = investment(
        &w,
        vec![opening_anchor(days_ago(10), 5000), txn(days_ago(2), -3000)],
    )
    .await;
    let preserved_old = balance_row(&w, account, days_ago(5), 10000).await;
    // The seed: the persisted balance of the day before the window.
    let preserved_mid = balance_row(&w, account, days_ago(3), 12000).await;
    let stale_future = balance_row(&w, account, days_from_now(5), 99000).await;

    materialize(&w, account, Strategy::Forward, Some(days_ago(2))).await;

    assert!(
        balance_exists(&w, preserved_old).await,
        "balance before window_start_date is preserved"
    );
    assert!(
        balance_exists(&w, preserved_mid).await,
        "balance before window_start_date is preserved"
    );
    assert!(
        !balance_exists(&w, stale_future).await,
        "balance after calc_end_date is purged"
    );
    let recalculated: Decimal =
        sqlx::query_scalar("SELECT balance FROM balances WHERE account_id = $1 AND date = $2")
            .bind(account)
            .bind(days_ago(2))
            .fetch_one(&*w.db)
            .await
            .unwrap();
    assert_eq!(recalculated, d(15000));
}

// account.balance must never show a future-dated balance row that a race left behind.
#[tokio::test]
async fn update_account_info_ignores_future_dated_balance_rows_even_if_one_exists() {
    let w = world().await;
    let account = investment(&w, vec![]).await;
    balance_row(&w, account, today(), 20000).await;
    balance_row(&w, account, days_from_now(3), 99000).await;
    w.set_cached_balance(account, 0, 0).await;

    let facts = AccountFacts::load(&w.db, account, today()).await.unwrap();
    let mut conn = w.db.acquire().await.unwrap();
    update_account_info(&mut conn, &facts, today())
        .await
        .unwrap();

    assert_eq!(cached_balance(&w, account).await.0, d(20000));
}

// A prior full sync materialized entries dated before the opening anchor; a later incremental
// sync must keep them: the purge's lower bound is the calculator's, not the anchor's.
#[tokio::test]
async fn incremental_sync_preserves_balances_dated_before_the_opening_anchor() {
    let w = world().await;
    let account = investment(
        &w,
        vec![
            opening_anchor(days_ago(5), 5000),
            reconciliation(days_ago(8), 3000),
        ],
    )
    .await;
    let pre_anchor = balance_row(&w, account, days_ago(8), 3000).await;
    let preserved_mid = balance_row(&w, account, days_ago(6), 4000).await;
    // The seed for the window starting two days ago.
    balance_row(&w, account, days_ago(3), 4000).await;

    materialize(&w, account, Strategy::Forward, Some(days_ago(2))).await;

    assert!(
        balance_exists(&w, pre_anchor).await,
        "balance before the opening anchor is preserved"
    );
    assert!(
        balance_exists(&w, preserved_mid).await,
        "balance between anchor and window is preserved"
    );
}

#[tokio::test]
async fn falls_back_to_full_recalculation_when_window_start_date_is_given_but_no_prior_balance_exists()
 {
    let w = world().await;
    let account = investment(
        &w,
        vec![opening_anchor(days_ago(5), 20000), txn(days_ago(3), -1000)],
    )
    .await;
    let wrong_pre_window = balance_row(&w, account, days_ago(4), 99999).await;
    let stale_before_anchor = balance_row(&w, account, days_ago(8), 99999).await;

    materialize(&w, account, Strategy::Forward, Some(days_ago(2))).await;

    let recalculated: Decimal = sqlx::query_scalar("SELECT balance FROM balances WHERE id = $1")
        .bind(wrong_pre_window)
        .fetch_one(&*w.db)
        .await
        .unwrap();
    assert_eq!(
        recalculated,
        d(20000),
        "reflects the full recalculation, not the stale value"
    );
    assert!(
        !balance_exists(&w, stale_before_anchor).await,
        "balance before the opening anchor is purged"
    );
}

#[tokio::test]
async fn purges_stale_balances_outside_calculated_range() {
    let w = world().await;
    let account = investment(
        &w,
        vec![
            opening_anchor(days_ago(2), 10000),
            txn(days_ago(1), 9000),
            txn(today(), 0),
        ],
    )
    .await;
    let stale_old = balance_row(&w, account, days_ago(5), 5000).await;
    let stale_future = balance_row(&w, account, days_from_now(2), 15000).await;
    assert_eq!(balance_count(&w, account).await, 2);

    materialize(&w, account, Strategy::Forward, None).await;

    assert_eq!(balance_count(&w, account).await, 3);
    assert!(!balance_exists(&w, stale_old).await);
    assert!(!balance_exists(&w, stale_future).await);
    assert_eq!(
        balance_dates(&w, account).await,
        vec![days_ago(2), days_ago(1), today()]
    );
}

#[tokio::test]
async fn reverse_materialization_persists_opening_boundary_adjustment() {
    let w = world().await;
    let opening = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
    let boundary = opening + chrono::Duration::days(1);
    let transaction_date = opening + chrono::Duration::days(2);
    let account = w
        .account(
            "Depository",
            "USD",
            Ledger {
                entries: vec![
                    current_anchor(opening + chrono::Duration::days(3), 1000),
                    txn(transaction_date, 200),
                    opening_anchor(opening, 1000),
                ],
                ..Default::default()
            },
        )
        .await;
    w.set_cached_balance(account, 1000, 1000).await;

    materialize(&w, account, Strategy::Reverse, None).await;

    let read = |date: NaiveDate| {
        let db = w.db.clone();
        async move {
            sqlx::query_as::<_, (Decimal, Decimal, Decimal, Decimal, Decimal)>(
                "SELECT start_balance, end_balance, cash_adjustments, cash_inflows, cash_outflows \
                 FROM balances WHERE account_id = $1 AND date = $2",
            )
            .bind(account)
            .bind(date)
            .fetch_one(&db)
            .await
            .unwrap()
        }
    };
    assert_eq!(read(opening).await.1, d(1000));
    let boundary_row = read(boundary).await;
    assert_eq!(boundary_row, (d(1000), d(1200), d(200), d(0), d(0)));
    let transaction_row = read(transaction_date).await;
    assert_eq!((transaction_row.0, transaction_row.1), (d(1200), d(1000)));
}

// The debug-log insert references the account row, so it waits on the materializer's `FOR UPDATE`
// lock; written from inside the lock's transaction it never gets past it. Two pool connections
// are all a materialization may need.
#[tokio::test]
async fn materializing_a_foreign_currency_account_writes_its_debug_log_without_deadlocking() {
    let w = world().await;
    let account = w
        .account(
            "CreditCard",
            "USD",
            Ledger {
                entries: vec![
                    opening_anchor(days_ago(2), 0),
                    txn_in(days_ago(1), 100, "EUR"),
                ],
                ..Default::default()
            },
        )
        .await;
    let small_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with((*w.db).connect_options().as_ref().clone())
        .await
        .unwrap();

    let materialized = tokio::time::timeout(
        Duration::from_secs(10),
        Materializer::new(account, Strategy::Forward, today()).materialize_balances(&small_pool),
    )
    .await;

    materialized
        .expect("materialization deadlocked on its own debug-log insert")
        .unwrap();
    let logs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM debug_log_entries WHERE account_id = $1 AND source = 'Balance::SyncCache'",
    )
    .bind(account)
    .fetch_one(&*w.db)
    .await
    .unwrap();
    assert_eq!(logs, 1);
    assert_eq!(balance_count(&w, account).await, 2);
}
