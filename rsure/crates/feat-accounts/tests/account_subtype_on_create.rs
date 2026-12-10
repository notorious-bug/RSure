//! Sure's `test/models/account_test.rb` cases on where a new account's subtype is stored. Sure keeps
//! the subtype on the accountable row (`depositories.subtype`), and the account form may name it
//! either nested (`account[accountable_attributes][subtype]`) or at the top level (`account[subtype]`).

mod common;

use axum::http::{Method, StatusCode};
use common::SignedIn;

/// The subtype stored on the accountable row of the account named `name`.
async fn stored_subtype(app: &SignedIn, name: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT d.subtype FROM accounts a JOIN depositories d ON d.id = a.accountable_id \
          WHERE a.name = $1",
    )
    .bind(name)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn subtype_set_as_a_top_level_account_attribute_persists_on_create() {
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::POST,
            "/depositories",
            "account[name]=Top Level Savings&account[balance]=100&account[currency]=USD\
             &account[opening_balance_date]=2025-01-15&account[subtype]=savings",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        stored_subtype(&app, "Top Level Savings").await.as_deref(),
        Some("savings")
    );
}

#[tokio::test]
async fn subtype_persists_on_create_when_attributes_arrive_in_permit_order() {
    let app = SignedIn::new().await;

    // The subtype arrives before the name and the balance, the order `permit` keeps.
    let response = app
        .send(
            Method::POST,
            "/depositories",
            "account[subtype]=savings&account[name]=Permit Order Savings&account[balance]=100\
             &account[currency]=USD&account[opening_balance_date]=2025-01-15",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        stored_subtype(&app, "Permit Order Savings")
            .await
            .as_deref(),
        Some("savings")
    );
}

#[tokio::test]
async fn a_nested_subtype_wins_over_a_top_level_one_on_create() {
    let app = SignedIn::new().await;

    // Sure applies `accountable_attributes` after the top-level writer, so the nested value stands.
    app.send(
        Method::POST,
        "/depositories",
        "account[name]=Both Forms&account[balance]=100&account[currency]=USD\
         &account[opening_balance_date]=2025-01-15&account[subtype]=savings\
         &account[accountable_attributes][subtype]=hsa",
    )
    .await;

    assert_eq!(
        stored_subtype(&app, "Both Forms").await.as_deref(),
        Some("hsa")
    );
}

// `subtype_assigned_before_accountable_is_built_is_not_dropped` and
// `subtype_assigned_before_accountable_type_is_not_dropped` are not ported: they exercise
// ActiveRecord's writer order (the accountable built lazily, the type known later). The Rust
// create writes the accountable row in one insert with its subtype, so no order can drop it.
