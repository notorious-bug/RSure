//! A transfer created through the public service changes both accounts after balance sync.

use chrono::NaiveDate;
use feat_transfers::creator::Creator;
use kernel::test_support::{self, identify};
use sqlx::types::Decimal;
use uuid::Uuid;

async fn account_balance(db: &kernel::db::Db, account_id: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn recompute_account(state: &kernel::AppState, account_id: Uuid) {
    let sync = kernel::sync::request(&state.db, account_id, None)
        .await
        .unwrap()
        .sync_id;
    engine_balances::syncer::perform_at(
        state,
        sync,
        NaiveDate::from_ymd_opt(2026, 12, 7)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn creating_a_transfer_recomputes_both_exact_closing_balances() {
    let db = test_support::test_db().await;
    let fixture_now = NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(10, 0, 0)
        .unwrap();
    test_support::fixtures_at(&db, fixture_now).await.unwrap();

    let source = identify("depository");
    let destination = identify("connected");
    let state = test_support::app_state(&db);

    // Establish the exact ledger balances before applying the transfer.
    recompute_account(&state, source).await;
    recompute_account(&state, destination).await;
    let source_before = account_balance(&db, source).await;
    let destination_before = account_balance(&db, destination).await;
    let amount = Decimal::from(125);

    Creator::new(
        identify("dylan_family"),
        source,
        destination,
        fixture_now.date(),
        amount,
    )
    .create(&db)
    .await
    .unwrap();

    recompute_account(&state, source).await;
    recompute_account(&state, destination).await;

    assert_eq!(account_balance(&db, source).await, source_before - amount);
    assert_eq!(
        account_balance(&db, destination).await,
        destination_before + amount
    );
}
