//! Sure's account ordering on the accounts index: the `order` parameter, the user's saved default
//! order, the stored manual order and the bar that offers each order.

mod common;

use axum::http::StatusCode;
use common::{SignedIn, body};
use kernel::test_support::identify;
use serde_json::json;

const CHECKING: &str = "Checking Account";
const PLAID: &str = "Plaid Depository Account";

/// Where `name` first appears in the index, so a test can compare two accounts' places.
fn position(html: &str, name: &str) -> usize {
    html.find(name)
        .unwrap_or_else(|| panic!("{name} is not listed: {html}"))
}

async fn save_preferences(app: &SignedIn, preferences: serde_json::Value) {
    sqlx::query("UPDATE users SET preferences = $2 WHERE id = $1")
        .bind(identify("family_admin"))
        .bind(preferences)
        .execute(&*app.db)
        .await
        .unwrap();
}

async fn save_default_order(app: &SignedIn, order: &str) {
    sqlx::query("UPDATE users SET default_account_order = $2 WHERE id = $1")
        .bind(identify("family_admin"))
        .bind(order)
        .execute(&*app.db)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_manual_order_lists_saved_accounts_in_their_saved_positions() {
    let app = SignedIn::new().await;
    save_preferences(
        &app,
        json!({ "manual_account_order": { "depository": [identify("connected"), identify("depository")] } }),
    )
    .await;

    let response = app.get("/accounts?order=manual").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(position(&html, PLAID) < position(&html, CHECKING), "{html}");
}

#[tokio::test]
async fn an_account_without_a_saved_position_follows_the_saved_ones() {
    let app = SignedIn::new().await;
    save_preferences(
        &app,
        json!({ "manual_account_order": { "depository": [identify("depository")] } }),
    )
    .await;

    let html = body(app.get("/accounts?order=manual").await).await;

    assert!(position(&html, CHECKING) < position(&html, PLAID), "{html}");
}

#[tokio::test]
async fn the_bar_offers_each_order_and_marks_the_chosen_one() {
    let app = SignedIn::new().await;

    let html = body(app.get("/accounts?order=balance_desc").await).await;

    for key in [
        "name_asc",
        "name_desc",
        "balance_asc",
        "balance_desc",
        "manual",
    ] {
        assert!(
            html.contains(&format!(r#"href="/accounts?order={key}""#)),
            "{key}: {html}"
        );
    }
    assert!(
        html.contains(r#"href="/accounts?order=balance_desc" aria-current="page""#),
        "{html}"
    );
    assert!(html.contains("Balance (High to Low)"), "{html}");
}

#[tokio::test]
async fn balance_orders_sort_by_amount() {
    let app = SignedIn::new().await;

    let ascending = body(app.get("/accounts?order=balance_asc").await).await;
    let descending = body(app.get("/accounts?order=balance_desc").await).await;

    // Collectable Account is 550 and Honda Accord 18000, both assets.
    assert!(position(&ascending, "Collectable Account") < position(&ascending, "Honda Accord"));
    assert!(position(&descending, "Honda Accord") < position(&descending, "Collectable Account"));
}

#[tokio::test]
async fn an_unknown_order_falls_back_to_the_saved_default() {
    let app = SignedIn::new().await;
    save_default_order(&app, "name_desc").await;

    let html = body(app.get("/accounts?order=bogus").await).await;

    assert!(position(&html, PLAID) < position(&html, CHECKING), "{html}");
}

#[tokio::test]
async fn the_saved_default_order_applies_without_a_parameter() {
    let app = SignedIn::new().await;
    save_default_order(&app, "name_desc").await;

    let html = body(app.get("/accounts").await).await;

    assert!(position(&html, PLAID) < position(&html, CHECKING), "{html}");
}
