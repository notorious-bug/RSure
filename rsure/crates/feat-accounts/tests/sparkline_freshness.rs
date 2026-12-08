//! Sure's `accounts#sparkline` cache behaviour when an account changes: the version moves with
//! the account's record, and a stale version is revalidated rather than cached.

mod common;

use axum::http::{StatusCode, header};
use common::SignedIn;
use kernel::test_support::identify;

/// The ETag of `path` without its quotes.
async fn version_of(app: &SignedIn, path: &str) -> String {
    let response = app.get(path).await;
    assert_eq!(response.status(), StatusCode::OK);
    response.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .trim_matches('"')
        .to_string()
}

#[tokio::test]
async fn the_sparkline_version_changes_when_the_account_changes() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    let path = format!("/accounts/{id}/sparkline");
    let before = version_of(&app, &path).await;

    sqlx::query("UPDATE accounts SET updated_at = updated_at + interval '1 second' WHERE id = $1")
        .bind(id)
        .execute(&*app.db)
        .await
        .unwrap();

    assert_ne!(version_of(&app, &path).await, before);
}

#[tokio::test]
async fn a_stale_version_is_revalidated_rather_than_cached() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    let path = format!("/accounts/{id}/sparkline");

    let response = app.get(&format!("{path}?v=outdated")).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "max-age=0, private, must-revalidate"
    );
}
