#![allow(clippy::too_many_arguments)]
//! The oracle comparison: materialized balances agree with a fresh calculation, and a stored
//! row that was altered is reported.

mod support;

use engine_balances::calc::Strategy;
use engine_balances::parity::{Difference, compare_account};
use support::*;

async fn ledger_account(w: &World) -> uuid::Uuid {
    let account = w
        .account(
            "Depository",
            "USD",
            Ledger {
                entries: vec![
                    opening_anchor(days_ago(3), 100),
                    txn(days_ago(2), -50),
                    txn(days_ago(1), 30),
                ],
                ..Default::default()
            },
        )
        .await;
    materialize(w, account, Strategy::Forward, None).await;
    account
}

#[tokio::test]
async fn materialized_balances_match_a_fresh_calculation() {
    let w = world().await;
    let account = ledger_account(&w).await;

    let differences = compare_account(&w.db, account, today()).await.unwrap();

    assert_eq!(differences, vec![]);
}

#[tokio::test]
async fn an_altered_stored_balance_and_an_extra_row_are_reported() {
    let w = world().await;
    let account = ledger_account(&w).await;
    sqlx::query(
        "UPDATE balances SET cash_inflows = cash_inflows + 1 WHERE account_id = $1 AND date = $2",
    )
    .bind(account)
    .bind(days_ago(1))
    .execute(&*w.db)
    .await
    .unwrap();
    balance_row(&w, account, days_ago(20), 5).await;

    let differences = compare_account(&w.db, account, today()).await.unwrap();

    assert!(differences.contains(&Difference::Extra { date: days_ago(20) }));
    assert!(differences.iter().any(|d| matches!(
        d,
        Difference::Column { date, column: "cash_inflows", .. } if *date == days_ago(1)
    )));
}
