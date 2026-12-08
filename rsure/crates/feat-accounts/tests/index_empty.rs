//! The accounts index for a family that has no accounts: the empty state, with a way to add one.

mod common;

use axum::http::StatusCode;
use common::{SignedIn, body};

#[tokio::test]
async fn the_index_of_a_family_without_accounts_shows_the_empty_state() {
    let app = SignedIn::with_empty_family().await;

    let response = app.get("/accounts").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("No accounts yet"), "{html}");
    assert!(html.contains(r#"href="/accounts/new""#), "{html}");
}
