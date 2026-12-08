//! Sure's `accounts_controller_test` for syncing one account: the request is recorded for that
//! account and the page returns to it.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, location};
use kernel::test_support::identify;
use uuid::Uuid;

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

#[tokio::test]
async fn should_sync_account() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    assert_eq!(pending_syncs(&app, id).await, 0);

    let response = app
        .send(Method::POST, &format!("/accounts/{id}/sync"), "")
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{id}"));
    assert!(pending_syncs(&app, id).await >= 1);
}
