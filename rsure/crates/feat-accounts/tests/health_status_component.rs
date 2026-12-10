//! Sure's `test/components/UI/account/health_status_test.rb` as the account page shows it: a healthy
//! account renders no status, and a failed sync renders its issue as a design-system alert.

mod common;

use chrono::{Duration, Utc};
use common::{SignedIn, body};
use kernel::test_support::identify;
use uuid::Uuid;

fn depository() -> Uuid {
    identify("depository")
}

#[tokio::test]
async fn renders_nothing_for_a_healthy_account() {
    let app = SignedIn::new().await;

    let html = body(app.get(&format!("/accounts/{}", depository())).await).await;

    assert!(
        !html.contains("data-testid=\"account-health-status\""),
        "{html}"
    );
}

#[tokio::test]
async fn a_failed_sync_renders_the_status_as_a_destructive_alert_with_its_hint() {
    let app = SignedIn::new().await;
    let created_at = (Utc::now() + Duration::hours(1)).naive_utc();
    sqlx::query(
        "INSERT INTO syncs (id, syncable_type, syncable_id, status, created_at, updated_at) \
         VALUES ($1, 'Account', $2, 'failed', $3, $3)",
    )
    .bind(Uuid::new_v4())
    .bind(depository())
    .bind(created_at)
    .execute(&*app.db)
    .await
    .unwrap();

    let html = body(app.get(&format!("/accounts/{}", depository())).await).await;

    let status = html
        .split_once("data-testid=\"account-health-status\"")
        .map(|(_, rest)| rest)
        .expect("the status is rendered");
    assert!(status.contains("The last sync failed"), "{html}");
    assert!(status.contains("bg-destructive/10"), "{html}");
    assert!(
        status.contains("The figures here may be out of date"),
        "{html}"
    );
}
