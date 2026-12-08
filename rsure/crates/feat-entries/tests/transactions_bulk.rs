mod common;

use axum::http::{Method, StatusCode};
use chrono::NaiveDate;
use common::{SignedIn, body, family_id};
use feat_entries::service::{Nature, NewTransaction, create_transaction};
use kernel::models::TransactionKind;
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

async fn add(app: &SignedIn, name: &str) {
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: name.to_string(),
            date: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            amount: Decimal::from_str("4.50").unwrap(),
            nature: Nature::Outflow,
            currency: "USD".to_string(),
            kind: TransactionKind::Standard,
            category_id: None,
            merchant_id: None,
            notes: None,
            excluded: false,
        },
    )
    .await
    .unwrap();
}

async fn entry_id(app: &SignedIn, name: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM entries WHERE name = $1")
        .bind(name)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn exists(app: &SignedIn, name: &str) -> bool {
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM entries WHERE name = $1")
        .bind(name)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    count > 0
}

async fn category_of(app: &SignedIn, name: &str) -> Option<Uuid> {
    sqlx::query_scalar(
        "SELECT t.category_id FROM transactions t \
         JOIN entries e ON e.entryable_id = t.id WHERE e.name = $1",
    )
    .bind(name)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn bulk_update_sets_the_category_on_the_checked_rows_only() {
    let app = SignedIn::new().await;
    add(&app, "First").await;
    add(&app, "Second").await;
    let first = entry_id(&app, "First").await;
    let category = identify("food_and_drink");

    let response = app
        .send(
            Method::POST,
            "/transactions/bulk_update",
            &format!("entry_ids%5B%5D={first}&category_id={category}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(category_of(&app, "First").await, Some(category));
    assert_eq!(category_of(&app, "Second").await, None);
}

#[tokio::test]
async fn bulk_deletion_removes_the_checked_rows_only() {
    let app = SignedIn::new().await;
    add(&app, "First").await;
    add(&app, "Second").await;
    let first = entry_id(&app, "First").await;

    let response = app
        .send(
            Method::POST,
            "/transactions/bulk_deletion",
            &format!("entry_ids%5B%5D={first}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert!(!exists(&app, "First").await);
    assert!(exists(&app, "Second").await);
}

#[tokio::test]
async fn unknown_ids_are_ignored_by_a_bulk_action() {
    let app = SignedIn::new().await;
    add(&app, "First").await;
    let first = entry_id(&app, "First").await;
    let unknown = Uuid::nil();

    let response = app
        .send(
            Method::POST,
            "/transactions/bulk_deletion",
            &format!("entry_ids%5B%5D={unknown}&entry_ids%5B%5D={first}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert!(!exists(&app, "First").await);
}

#[tokio::test]
async fn the_list_offers_row_checkboxes_and_bulk_actions() {
    let app = SignedIn::new().await;
    add(&app, "First").await;

    let html = body(app.get("/transactions").await).await;

    assert!(html.contains("name=\"entry_ids[]\""), "{html}");
    assert!(
        html.contains("formaction=\"/transactions/bulk_deletion\""),
        "{html}"
    );
    assert!(html.contains("name=\"category_id\""), "{html}");
}
