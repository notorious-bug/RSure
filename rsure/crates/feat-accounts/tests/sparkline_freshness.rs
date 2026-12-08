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

/// The ETag a request for `path` answers with, as a quoted value for `If-None-Match`.
async fn etag_of(app: &SignedIn, path: &str) -> String {
    let response = app.get(path).await;
    assert_eq!(response.status(), StatusCode::OK);
    response.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn sparkline_stays_fresh_when_another_account_syncs() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    let path = format!("/accounts/{id}/sparkline");
    let etag = etag_of(&app, &path).await;

    sqlx::query("UPDATE families SET latest_sync_completed_at = now() WHERE id = $1")
        .bind(common::family_id())
        .execute(&*app.db)
        .await
        .unwrap();

    let response = app
        .get_with(&path, &[(header::IF_NONE_MATCH, etag.as_str())])
        .await;
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn sparkline_is_re_rendered_after_the_accounts_own_sync_completes() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    let path = format!("/accounts/{id}/sparkline");
    let etag = etag_of(&app, &path).await;

    // A sync that completes a minute later than the request above.
    sqlx::query(
        "INSERT INTO syncs (id, syncable_type, syncable_id, status, completed_at, created_at, updated_at) \
         VALUES ($1, 'Account', $2, 'completed', now() + interval '1 minute', now(), now())",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(id)
    .execute(&*app.db)
    .await
    .unwrap();

    let response = app
        .get_with(&path, &[(header::IF_NONE_MATCH, etag.as_str())])
        .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn an_investment_sparkline_is_re_rendered_after_any_family_sync() {
    let app = SignedIn::new().await;
    let id = identify("investment");
    let path = format!("/accounts/{id}/sparkline");
    let etag = etag_of(&app, &path).await;

    sqlx::query(
        "UPDATE families SET latest_sync_completed_at = now() + interval '1 minute' WHERE id = $1",
    )
    .bind(common::family_id())
    .execute(&*app.db)
    .await
    .unwrap();

    let response = app
        .get_with(&path, &[(header::IF_NONE_MATCH, etag.as_str())])
        .await;
    assert_eq!(response.status(), StatusCode::OK);
}
