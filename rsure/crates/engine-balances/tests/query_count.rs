//! "Speed matters": the queries a sync issues must not grow with the days of history (Sure's
//! tests count them with `sql_query_capture`).

mod support;

use chrono::Duration;
use engine_balances::calc::Strategy;
use kernel::test_support::capture_sql;
use support::*;
use uuid::Uuid;

/// An account with an opening anchor `days` ago and a transaction every day since.
async fn account_with_history(w: &World, days: i64) -> Uuid {
    let mut entries = vec![opening_anchor(days_ago(days + 1), 1000)];
    for n in 0..days {
        entries.push(txn(days_ago(n), 10));
    }
    w.account(
        "Depository",
        "USD",
        Ledger {
            entries,
            ..Default::default()
        },
    )
    .await
}

async fn queries_to_materialize(w: &World, account: Uuid, strategy: Strategy) -> Vec<String> {
    let ((), queries) = capture_sql(materialize(w, account, strategy, None)).await;
    queries
}

#[tokio::test]
async fn a_forward_sync_issues_the_same_queries_for_a_week_as_for_a_year_of_history() {
    let w = world().await;
    let short = account_with_history(&w, 7).await;
    let long = account_with_history(&w, 365).await;

    let few = queries_to_materialize(&w, short, Strategy::Forward).await;
    let many = queries_to_materialize(&w, long, Strategy::Forward).await;

    assert!(!few.is_empty(), "the capture saw no queries");
    assert_eq!(few.len(), many.len(), "{few:#?}\n{many:#?}");
    assert_eq!(balance_count(&w, long).await, 367);
}

#[tokio::test]
async fn a_reverse_sync_issues_the_same_queries_for_a_week_as_for_a_year_of_history() {
    let w = world().await;
    let mut accounts = Vec::new();
    for days in [7, 365] {
        let account = w
            .account(
                "Depository",
                "USD",
                Ledger {
                    entries: (0..days)
                        .map(|n| txn(today() - Duration::days(n), 10))
                        .chain([current_anchor(today(), 5000)])
                        .collect(),
                    ..Default::default()
                },
            )
            .await;
        accounts.push(account);
    }

    let few = queries_to_materialize(&w, accounts[0], Strategy::Reverse).await;
    let many = queries_to_materialize(&w, accounts[1], Strategy::Reverse).await;

    assert!(!few.is_empty());
    assert_eq!(few.len(), many.len(), "{few:#?}\n{many:#?}");
}

#[tokio::test]
async fn the_capture_leaves_out_transaction_control_statements() {
    let w = world().await;

    let (_, queries) = capture_sql(async {
        let mut tx = w.db.begin().await.unwrap();
        sqlx::query("SELECT 1").execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    })
    .await;

    assert_eq!(queries, ["SELECT 1"]);
}
