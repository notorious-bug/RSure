//! Ports of account model cases from Sure's `test/models/account_test.rb` that the manual account
//! routes can observe: whether a balance change or a creation schedules the account's sync.

mod common;

use axum::http::{Method, StatusCode};
use common::SignedIn;
use kernel::test_support::identify;
use uuid::Uuid;

const DEPOSITORY_FORM: &str = "account[name]=Test Account&account[balance]=100\
    &account[currency]=USD&account[opening_balance_date]=2025-01-15\
    &account[accountable_attributes][subtype]=checking";

async fn pending_syncs(app: &SignedIn, account: Uuid) -> i64 {
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM syncs WHERE syncable_type = 'Account' AND syncable_id = $1 \
           AND status = 'pending'",
    )
    .bind(account)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    count
}

/// `set_current_balance` with its default: a changed balance schedules the account's sync.
#[tokio::test]
async fn set_current_balance_schedules_an_account_sync_by_default() {
    let app = SignedIn::new().await;
    let id = identify("depository");

    let response = app
        .send(
            Method::PATCH,
            &format!("/depositories/{id}"),
            "account[name]=Checking&account[balance]=1234",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(pending_syncs(&app, id).await, 1);
}

/// `create_and_sync calls sync_later by default`: creating an account schedules its sync.
#[tokio::test]
async fn create_and_sync_calls_sync_later_by_default() {
    let app = SignedIn::new().await;

    let response = app
        .send(Method::POST, "/depositories", DEPOSITORY_FORM)
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let id: Uuid = sqlx::query_scalar("SELECT id FROM accounts WHERE name = 'Test Account'")
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(pending_syncs(&app, id).await, 1);
}
