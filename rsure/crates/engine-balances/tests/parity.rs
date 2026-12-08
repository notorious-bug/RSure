#![allow(clippy::too_many_arguments)]
//! The oracle comparison: materialized balances agree with a fresh calculation, and a stored
//! row that was altered is reported.

mod support;

use engine_balances::calc::Strategy;
use engine_balances::parity::{Difference, compare_account};
use support::*;

/// `Account#linked?` needs the plaid account the row points at to exist: fixtures that name one
/// without loading it (as Sure's `plaid_account: one` does) leave a manual account.
#[tokio::test]
async fn a_dangling_plaid_account_id_does_not_link_the_account() {
    use engine_balances::facts::AccountFacts;
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    let plaid_account = uuid::Uuid::new_v4();
    // The fixture loader writes such rows with foreign keys off.
    let mut tx = w.db.begin().await.unwrap();
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE accounts SET plaid_account_id = $2 WHERE id = $1")
        .bind(account)
        .bind(plaid_account)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let dangling = AccountFacts::load(&w.db, account, today()).await.unwrap();

    let item: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO plaid_items (family_id, plaid_id, created_at, updated_at) \
         VALUES ($1, 'item', now(), now()) RETURNING id",
    )
    .bind(w.family_id)
    .fetch_one(&*w.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plaid_accounts (id, plaid_item_id, plaid_id, name, plaid_type, currency, \
           created_at, updated_at) VALUES ($1, $2, 'acct', 'n', 'depository', 'USD', now(), now())",
    )
    .bind(plaid_account)
    .bind(item)
    .execute(&*w.db)
    .await
    .unwrap();
    let present = AccountFacts::load(&w.db, account, today()).await.unwrap();

    assert!(!dangling.linked);
    assert!(present.linked);
}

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
