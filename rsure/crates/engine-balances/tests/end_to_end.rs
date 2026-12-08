//! Creating a transaction through the entries service updates the account's balances once the
//! queued `sync_account` job has run. These tests use the real clock, as the job does.

mod support;

use chrono::{Duration, Utc};
use feat_entries::service::{Nature, NewTransaction, create_transaction};
use kernel::jobs::Registry;
use kernel::models::TransactionKind;
use kernel::test_support::app_state;
use rust_decimal::Decimal;
use support::*;

async fn run_queued_jobs(state: &kernel::AppState) -> usize {
    let mut registry = Registry::default();
    engine_balances::register_jobs(&mut registry);
    let mut ran = 0;
    while kernel::jobs::run_next(state, &registry, Utc::now().naive_utc())
        .await
        .unwrap()
    {
        ran += 1;
    }
    ran
}

#[tokio::test]
async fn a_new_transaction_changes_the_balances_after_the_sync_job_runs() {
    let w = world().await;
    let state = app_state(&w.db);
    let now = Utc::now().date_naive();
    let account = w
        .account(
            "Depository",
            "USD",
            Ledger {
                entries: vec![opening_anchor(now - Duration::days(10), 1000)],
                ..Default::default()
            },
        )
        .await;
    kernel::sync::request(&w.db, account, None).await.unwrap();
    assert_eq!(run_queued_jobs(&state).await, 1);
    assert_eq!(cached_balance(&w, account).await.0, d(1000));

    create_transaction(
        &state,
        w.family_id,
        NewTransaction {
            account_id: account,
            name: "Groceries".into(),
            date: now - Duration::days(3),
            amount: d(30),
            nature: Nature::Outflow,
            currency: "USD".into(),
            kind: TransactionKind::Standard,
            category_id: None,
            merchant_id: None,
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap();

    // Nothing is recalculated until the queued job runs.
    assert_eq!(cached_balance(&w, account).await.0, d(1000));
    assert_eq!(run_queued_jobs(&state).await, 1);

    assert_eq!(cached_balance(&w, account).await.0, d(970));
    let on_the_day: Decimal =
        sqlx::query_scalar("SELECT balance FROM balances WHERE account_id = $1 AND date = $2")
            .bind(account)
            .bind(now - Duration::days(3))
            .fetch_one(&*w.db)
            .await
            .unwrap();
    let day_before: Decimal =
        sqlx::query_scalar("SELECT balance FROM balances WHERE account_id = $1 AND date = $2")
            .bind(account)
            .bind(now - Duration::days(4))
            .fetch_one(&*w.db)
            .await
            .unwrap();
    assert_eq!((day_before, on_the_day), (d(1000), d(970)));
}
