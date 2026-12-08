//! The accounts index and the new-account method selector.

mod common;

use axum::http::StatusCode;
use common::{SignedIn, body};
use kernel::test_support::identify;

#[tokio::test]
async fn the_index_lists_the_family_accounts_by_name() {
    let app = SignedIn::new().await;
    let name: String = sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(identify("depository"))
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let response = app.get("/accounts").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(&name), "{html}");
    assert!(
        html.contains(&format!(r#"href="/accounts/{}""#, identify("depository"))),
        "{html}"
    );
}

#[tokio::test]
async fn the_method_selector_offers_each_simple_type() {
    let app = SignedIn::new().await;

    let response = app.get("/accounts/new").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("How would you like to add it?"), "{html}");
    for path in [
        "/depositories/new",
        "/credit_cards/new",
        "/vehicles/new",
        "/other_assets/new",
        "/other_liabilities/new",
    ] {
        assert!(
            html.contains(&format!(r#"href="{path}""#)),
            "missing {path}: {html}"
        );
    }
}
