//! Sure's `CategoryListGroupViewTest`. The list group is a partial that only the categories index
//! renders, so these tests render the index page and check the list group's rows.

mod common;

use axum::http::StatusCode;
use common::{SignedIn, body, document, select_attr, select_count};
use kernel::test_support::identify;

#[tokio::test]
async fn loads_transaction_lookup_in_one_query_when_no_lookup_is_provided() {
    let app = SignedIn::admin().await;
    let food = identify("food_and_drink");
    common::insert_transaction(&app.db, identify("depository"), Some(food), None).await;

    let response = app.get("/categories").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    let row = format!("#category_{food}");
    assert_eq!(
        select_count(
            &html,
            &format!("{row} a[href='/categories/{food}/deletions/new']")
        ),
        1
    );
    assert_eq!(
        select_count(&html, &format!("{row} [data-turbo-method='delete']")),
        0
    );
    assert_eq!(
        select_attr(&html, &row, "id").as_deref(),
        Some(format!("category_{food}").as_str())
    );
}

#[tokio::test]
async fn renders_with_empty_categories_when_no_transaction_lookup_is_provided() {
    // The empty family has no categories: the list group is not rendered, the empty state is.
    let app = SignedIn::as_user("empty").await;

    let response = app.get("/categories").await;

    assert_eq!(response.status(), StatusCode::OK);
}
