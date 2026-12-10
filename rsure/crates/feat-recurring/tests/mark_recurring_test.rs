//! The mark-as-recurring actions on a transaction and a transfer (WS-23b, task P1).

mod common;

#[path = "common/p1.rs"]
mod p1;

use axum::http::StatusCode;
use p1::*;

#[tokio::test]
async fn marking_a_transaction_creates_a_series_and_returns_to_the_list() {
    let app = SignedIn::admin().await;
    let entry = create_entry(
        &app.db,
        label("depository"),
        "CITY GYM",
        rust_decimal::Decimal::new(3900, 2),
        30,
        None,
    )
    .await;
    let transaction = transaction_of(&app.db, entry).await;
    let before = row_count(&app.db, "recurring_transactions").await;

    let response = app
        .post(&format!("/transactions/{transaction}/mark_as_recurring"))
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/transactions");
    assert_eq!(
        row_count(&app.db, "recurring_transactions").await,
        before + 1
    );
}

#[tokio::test]
async fn marking_a_transaction_twice_is_refused_the_second_time() {
    let app = SignedIn::admin().await;
    let entry = create_entry(
        &app.db,
        label("depository"),
        "CITY GYM",
        rust_decimal::Decimal::new(3900, 2),
        30,
        None,
    )
    .await;
    let transaction = transaction_of(&app.db, entry).await;
    let path = format!("/transactions/{transaction}/mark_as_recurring");
    app.post(&path).await;
    let before = row_count(&app.db, "recurring_transactions").await;

    let response = app.post(&path).await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(row_count(&app.db, "recurring_transactions").await, before);
}

#[tokio::test]
async fn marking_an_unknown_transaction_is_not_found() {
    let app = SignedIn::admin().await;

    let response = app
        .post(&format!(
            "/transactions/{}/mark_as_recurring",
            uuid::Uuid::new_v4()
        ))
        .await;

    assert_eq!(status(&response), StatusCode::NOT_FOUND);
}
