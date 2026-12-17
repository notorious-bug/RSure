mod web_support;

use axum::http::StatusCode;
use web_support::SignedIn;

#[tokio::test]
async fn the_routes_are_mounted() {
    let browser = SignedIn::admin().await;
    let response = browser.get("/budgets").await;
    assert_ne!(response.status(), StatusCode::NOT_FOUND);
}
