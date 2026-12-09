//! Sure's `Category::DeletionsControllerTest`: the delete dialog and deleting with or without a
//! replacement category.

mod common;

use axum::http::Method;
use axum::http::StatusCode;
use common::{SignedIn, body, document, location, select_count, select_texts};
use kernel::test_support::identify;
use uuid::Uuid;

async fn category_count(app: &SignedIn) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM categories WHERE family_id = $1")
        .bind(identify("dylan_family"))
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

/// `category.transactions.count`.
async fn transactions_of(app: &SignedIn, category: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM transactions WHERE category_id = $1")
        .bind(category)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn new() {
    let app = SignedIn::admin().await;
    let food = identify("food_and_drink");

    let response = app.get(&format!("/categories/{food}/deletions/new")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    assert_eq!(select_count(&html, "turbo-frame#modal"), 1);
    assert_eq!(
        select_texts(&html, "turbo-frame#modal button span.min-w-0.truncate")
            .iter()
            .filter(|text| text.as_str() == r#"Delete "Food & Drink" and leave uncategorized"#)
            .count(),
        1
    );
}

#[tokio::test]
async fn create_with_replacement() {
    let app = SignedIn::admin().await;
    let category = identify("food_and_drink");
    let replacement = identify("income");
    let moved = transactions_of(&app, category).await;
    assert!(moved > 0);
    let before = category_count(&app).await;
    let replacement_before = transactions_of(&app, replacement).await;

    let response = app
        .send(
            Method::POST,
            &format!("/categories/{category}/deletions"),
            &format!("replacement_category_id={replacement}"),
        )
        .await;

    assert_eq!(category_count(&app).await, before - 1);
    assert_eq!(
        transactions_of(&app, replacement).await,
        replacement_before + moved
    );
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
}

#[tokio::test]
async fn create_without_replacement() {
    let app = SignedIn::admin().await;
    let category = identify("food_and_drink");
    let moved = transactions_of(&app, category).await;
    assert!(moved > 0);
    let before = category_count(&app).await;
    let uncategorized_before: i64 =
        sqlx::query_scalar("SELECT count(*) FROM transactions WHERE category_id IS NULL")
            .fetch_one(&*app.db)
            .await
            .unwrap();

    let response = app
        .send(
            Method::POST,
            &format!("/categories/{category}/deletions"),
            "",
        )
        .await;

    assert_eq!(category_count(&app).await, before - 1);
    let uncategorized_after: i64 =
        sqlx::query_scalar("SELECT count(*) FROM transactions WHERE category_id IS NULL")
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_eq!(uncategorized_after, uncategorized_before + moved);
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
}
