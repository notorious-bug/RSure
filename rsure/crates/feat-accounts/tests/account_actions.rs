//! Sure's account actions: setting and clearing the transaction default, syncing every account, and
//! storing the drag-and-drop order of one account group.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, location};
use kernel::test_support::identify;
use uuid::Uuid;

const PROPERTY: &str = "account[name]=Cabin&account[balance]=250000.00&account[currency]=USD\
    &account[opening_balance_date]=2025-01-15&account[accountable_attributes][year_built]=1990\
    &account[accountable_attributes][area_value]=1500&account[accountable_attributes][area_unit]=sqft";

/// The viewer's transaction default account, as stored on the user.
async fn default_account(app: &SignedIn) -> Option<Uuid> {
    sqlx::query_scalar("SELECT default_account_id FROM users WHERE id = $1")
        .bind(identify("family_admin"))
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn pending_syncs(app: &SignedIn, account: Uuid) -> i64 {
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM syncs WHERE syncable_type = 'Account' AND syncable_id = $1 \
           AND status = 'pending'",
    )
    .bind(account)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    count
}

#[tokio::test]
async fn set_default_makes_a_depository_the_viewers_default() {
    let app = SignedIn::new().await;
    let id = identify("depository");

    let response = app
        .send(Method::PATCH, &format!("/accounts/{id}/set_default"), "")
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/accounts");
    assert_eq!(default_account(&app).await, Some(id));
}

#[tokio::test]
async fn set_default_refuses_a_property_and_leaves_the_default_alone() {
    let app = SignedIn::new().await;
    let created = app.send(Method::POST, "/properties", PROPERTY).await;
    let property: Uuid = location(&created)
        .strip_prefix("/accounts/")
        .unwrap()
        .parse()
        .unwrap();

    let response = app
        .send(
            Method::PATCH,
            &format!("/accounts/{property}/set_default"),
            "",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/accounts");
    assert_eq!(default_account(&app).await, None);
}

#[tokio::test]
async fn remove_default_clears_the_default() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    app.send(Method::PATCH, &format!("/accounts/{id}/set_default"), "")
        .await;

    let response = app
        .send(Method::PATCH, &format!("/accounts/{id}/remove_default"), "")
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(default_account(&app).await, None);
}

#[tokio::test]
async fn sync_all_requests_a_sync_for_each_account_and_returns_to_the_list() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    assert_eq!(pending_syncs(&app, id).await, 0);

    let response = app.send(Method::POST, "/accounts/sync_all", "").await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/accounts");
    assert!(pending_syncs(&app, id).await >= 1);
}

#[tokio::test]
async fn reorder_stores_the_drag_order_of_the_group() {
    let app = SignedIn::new().await;
    let id = identify("depository");

    let response = app
        .send(
            Method::PATCH,
            "/accounts/reorder",
            &format!("group=depository&account_ids%5B%5D={id}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let order: String = sqlx::query_scalar(
        "SELECT preferences->'manual_account_order'->>'depository' FROM users WHERE id = $1",
    )
    .bind(identify("family_admin"))
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert!(order.contains(&id.to_string()), "{order}");
}

#[tokio::test]
async fn reorder_refuses_a_group_that_is_not_an_account_type() {
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::PATCH,
            "/accounts/reorder",
            &format!("group=nope&account_ids%5B%5D={}", identify("depository")),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}
