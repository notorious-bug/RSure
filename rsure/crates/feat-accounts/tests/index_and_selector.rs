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
        "/depositories/new?step=method_select",
        "/properties/new?step=method_select",
        "/vehicles/new?step=method_select",
        "/credit_cards/new?step=method_select",
        "/other_assets/new?step=method_select",
        "/other_liabilities/new?step=method_select",
    ] {
        assert!(
            html.contains(&format!(r#"href="{path}""#)),
            "missing {path}: {html}"
        );
    }
}

/// Sure's `accounts/_account_type`: each type links to its `new` page with `step=method_select` and
/// the page's `return_to`, the parameters sorted as Rails' `to_query` sorts them and escaped as the
/// `href` attribute escapes them.
#[tokio::test]
async fn the_type_links_carry_the_return_to() {
    let app = SignedIn::new().await;

    let response = app.get("/accounts/new?return_to=%2Fbudgets%2Fabc").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(
        html.contains(
            r#"href="/depositories/new?return_to=%2Fbudgets%2Fabc&amp;step=method_select""#
        ),
        "{html}"
    );
    assert!(
        html.contains(
            r#"href="/credit_cards/new?return_to=%2Fbudgets%2Fabc&amp;step=method_select""#
        ),
        "{html}"
    );
}

/// Sure's `depositories/new` with `step=method_select` shows the method selector, whose manual
/// entry link keeps the `return_to` and drops the step.
#[tokio::test]
async fn the_depository_method_selector_keeps_the_return_to_on_manual_entry() {
    let app = SignedIn::new().await;

    let response = app
        .get("/depositories/new?return_to=%2Fbudgets%2Fabc&step=method_select")
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("How would you like to add it?"), "{html}");
    assert!(
        html.contains(r#"href="/depositories/new?return_to=%2Fbudgets%2Fabc""#),
        "{html}"
    );
    assert!(!html.contains(r#"name="account[name]""#), "{html}");
}
