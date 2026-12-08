//! Sure's `Account::HealthStatus` for manual accounts (the latest sync's problem, shown on the account
//! page), and the colour avatar that marks each account by its type.

mod common;

use axum::http::StatusCode;
use chrono::{Duration, NaiveDateTime, Utc};
use common::{SignedIn, body};
use kernel::test_support::identify;
use uuid::Uuid;

const FAILED: &str = "The last sync failed";
const UNFINISHED: &str = "The last sync did not finish";
const HINT: &str = "The figures here may be out of date";

async fn sync(app: &SignedIn, account: Uuid, status: &str, created_at: NaiveDateTime) {
    sqlx::query(
        "INSERT INTO syncs (id, syncable_type, syncable_id, status, created_at, updated_at) \
         VALUES ($1, 'Account', $2, $3, $4, $4)",
    )
    .bind(Uuid::new_v4())
    .bind(account)
    .bind(status)
    .bind(created_at)
    .execute(&*app.db)
    .await
    .unwrap();
}

/// Drops the fixtures' own syncs, which load later than a backdated test sync would, so that the
/// sync a test writes is the account's latest.
async fn forget_syncs(app: &SignedIn, account: Uuid) {
    sqlx::query("DELETE FROM syncs WHERE syncable_type = 'Account' AND syncable_id = $1")
        .bind(account)
        .execute(&*app.db)
        .await
        .unwrap();
}

async fn account_page(app: &SignedIn, account: Uuid) -> String {
    let response = app.get(&format!("/accounts/{account}")).await;
    assert_eq!(response.status(), StatusCode::OK);
    body(response).await
}

#[tokio::test]
async fn a_failed_latest_sync_is_reported_on_the_account_page() {
    let app = SignedIn::new().await;
    let checking = identify("depository");
    forget_syncs(&app, checking).await;
    sync(&app, checking, "failed", Utc::now().naive_utc()).await;

    let html = account_page(&app, checking).await;

    assert!(html.contains(FAILED), "{html}");
    assert!(html.contains(HINT), "{html}");
}

#[tokio::test]
async fn a_later_completed_sync_clears_an_earlier_failure() {
    let app = SignedIn::new().await;
    let checking = identify("depository");
    forget_syncs(&app, checking).await;
    let now = Utc::now().naive_utc();
    sync(&app, checking, "failed", now - Duration::hours(1)).await;
    sync(&app, checking, "completed", now).await;

    let html = account_page(&app, checking).await;

    assert!(!html.contains(FAILED), "{html}");
}

#[tokio::test]
async fn a_pending_sync_past_its_visible_time_is_reported_as_unfinished() {
    let app = SignedIn::new().await;
    let checking = identify("depository");
    forget_syncs(&app, checking).await;
    sync(
        &app,
        checking,
        "pending",
        Utc::now().naive_utc() - Duration::minutes(10),
    )
    .await;

    let html = account_page(&app, checking).await;

    assert!(html.contains(UNFINISHED), "{html}");
}

#[tokio::test]
async fn a_recent_pending_sync_is_not_reported() {
    let app = SignedIn::new().await;
    let checking = identify("depository");
    forget_syncs(&app, checking).await;
    sync(&app, checking, "pending", Utc::now().naive_utc()).await;

    let html = account_page(&app, checking).await;

    assert!(!html.contains(UNFINISHED), "{html}");
}

#[tokio::test]
async fn the_account_page_marks_the_account_with_its_type_colour() {
    let app = SignedIn::new().await;

    let html = account_page(&app, identify("depository")).await;

    assert!(html.contains("#875BF7"), "{html}");
}

#[tokio::test]
async fn the_index_marks_each_account_with_its_type_colour() {
    let app = SignedIn::new().await;

    let response = app.get("/accounts").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    // Depository (#875BF7) and Vehicle (#F23E94) are both listed.
    assert!(html.contains("#875BF7"), "{html}");
    assert!(html.contains("#F23E94"), "{html}");
}
