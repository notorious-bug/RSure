//! `GET`, `PATCH` and `DELETE /transactions/:id`: the edit form, the update and the delete.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, body, family_id, location};
use feat_entries::service::{Nature, NewTransaction, create_transaction};
use kernel::models::TransactionKind;
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

/// Creates a lunch on the checking account and returns its entry id.
async fn lunch(app: &SignedIn) -> Uuid {
    create_transaction(
        &app.state,
        family_id(),
        NewTransaction {
            account_id: identify("depository"),
            name: "Lunch".to_string(),
            date: chrono::NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            amount: Decimal::from_str("12.50").unwrap(),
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
    .unwrap()
}

fn path(id: Uuid) -> String {
    format!("/transactions/{id}")
}

async fn stored(app: &SignedIn, id: Uuid) -> Option<(String, Decimal)> {
    sqlx::query_as("SELECT name, amount FROM entries WHERE id = $1")
        .bind(id)
        .fetch_optional(&*app.db)
        .await
        .unwrap()
}

/// The edited fields, already URL-encoded: a brunch that is money in.
fn brunch(account: &str) -> String {
    format!(
        "entry%5Bname%5D=Brunch&entry%5Bdate%5D=2026-03-11&entry%5Bamount%5D=20\
         &entry%5Bcurrency%5D=USD&entry%5Bnature%5D=inflow&entry%5Baccount_id%5D={account}\
         &entry%5Bexcluded%5D=0"
    )
}

#[tokio::test]
async fn the_edit_form_shows_the_stored_transaction() {
    let app = SignedIn::new().await;
    let id = lunch(&app).await;

    let response = app.get(&path(id)).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("value=\"Lunch\""), "{html}");
    assert!(
        html.contains("name=\"entry[amount]\" value=\"12.5\""),
        "{html}"
    );
    assert!(html.contains("name=\"_method\" value=\"patch\""), "{html}");
    assert!(html.contains(&format!(
        "data-tag-select-update-url-value=\"/transactions/{id}/tags\""
    )));
}

#[tokio::test]
async fn inline_tag_edits_merge_changes_from_two_pickers() {
    let app = SignedIn::new().await;
    let entry = lunch(&app).await;
    let add = identify("one");
    let another = identify("two");
    let path = format!("/transactions/{entry}/tags");
    let response = app
        .send(Method::PATCH, &path, &format!("toggle_tag_id={another}"))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let response = app
        .patch_json(
            &path,
            serde_json::json!({ "tag_ids": [add], "previous_tag_ids": [] }),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut tags = vec![add, another];
    tags.sort_unstable();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body(response).await).unwrap(),
        serde_json::json!({ "tag_ids": tags })
    );
}

#[tokio::test]
async fn a_patch_updates_the_fields_and_redirects_to_the_account() {
    let app = SignedIn::new().await;
    let id = lunch(&app).await;

    let response = app
        .send(
            Method::PATCH,
            &path(id),
            &brunch(&identify("depository").to_string()),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        format!("/accounts/{}", identify("depository"))
    );
    assert_eq!(
        stored(&app, id).await,
        Some(("Brunch".to_string(), Decimal::from_str("-20").unwrap()))
    );
}

#[tokio::test]
async fn a_patch_that_moves_the_account_is_rejected_with_422() {
    let app = SignedIn::new().await;
    let id = lunch(&app).await;
    let other = identify("credit_card").to_string();

    let response = app.send(Method::PATCH, &path(id), &brunch(&other)).await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        stored(&app, id).await,
        Some(("Lunch".to_string(), Decimal::from_str("12.50").unwrap()))
    );
}

#[tokio::test]
async fn a_delete_removes_the_transaction_and_redirects_to_the_account() {
    let app = SignedIn::new().await;
    let id = lunch(&app).await;

    let response = app.send(Method::DELETE, &path(id), "").await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        format!("/accounts/{}", identify("depository"))
    );
    assert_eq!(stored(&app, id).await, None);
}

#[tokio::test]
async fn an_unknown_transaction_is_not_found() {
    let app = SignedIn::new().await;
    let unknown = Uuid::from_u128(7);

    assert_eq!(
        app.get(&path(unknown)).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.send(Method::DELETE, &path(unknown), "").await.status(),
        StatusCode::NOT_FOUND
    );
}
