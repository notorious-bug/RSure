//! Port of Sure's `test/controllers/family_merchants_controller_test.rb`.
//!
//! Skipped, with the reason:
//! - the three provider-merchant tests ("changing a provider merchant's website ...", "saving a
//!   provider merchant unchanged ..."): provider merchants are out of scope for WS-13.
//! - "should upload merchant logo" and "should remove merchant logo": logos are out of scope.
//! - "guest cannot create merchant", "guest cannot destroy merchant", "member can create
//!   merchant": roles are dropped (single user).
//! - the four "enhance ..." tests and "the Enhance button shows ...": merchant enhancement is AI.
//!
//! Ignored until the merchant picker's option markup is reachable from the taxonomy routes:
//! "should create merchant as json" (its `html` field is `DS::MerchantSelect` option markup).
//!
//! Added, not in Sure's file: "merge renders the family merchants as sources" and "perform merge
//! moves transactions ...", because `merge`/`perform_merge` are in WS-13's scope and Sure covers
//! them only in its model tests.

mod common;

use axum::http::{Method, StatusCode};
use common::signed_in::{SignedIn, body, form, location, status};
use common::*;
use kernel::db::Db;
use kernel::test_support::identify;

async fn family_merchant_count(db: &Db) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM merchants WHERE family_id = $1 AND type = 'FamilyMerchant'",
    )
    .bind(dylan_family())
    .fetch_one(db)
    .await
    .expect("count")
}

async fn merchant_color(db: &Db, name: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT color FROM merchants WHERE family_id = $1 AND type = 'FamilyMerchant' AND name = $2",
    )
    .bind(dylan_family())
    .bind(name)
    .fetch_optional(db)
    .await
    .expect("query")
    .flatten()
}

#[tokio::test]
async fn index() {
    let app = SignedIn::new().await;

    let response = app.get("/family_merchants").await;

    assert_eq!(status(&response), StatusCode::OK);
}

#[tokio::test]
async fn new() {
    let app = SignedIn::new().await;

    let response = app.get("/family_merchants/new").await;

    assert_eq!(status(&response), StatusCode::OK);
}

#[tokio::test]
async fn should_create_merchant() {
    let app = SignedIn::new().await;
    let before = family_merchant_count(&app.db).await;

    let response = app
        .send(
            Method::POST,
            "/family_merchants",
            &form(&[
                ("family_merchant[name]", "new merchant"),
                ("family_merchant[color]", "#000000"),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/family_merchants");
    assert_eq!(family_merchant_count(&app.db).await, before + 1);
    assert_eq!(
        merchant_color(&app.db, "new merchant").await.as_deref(),
        Some("#000000")
    );
}

#[tokio::test]
async fn should_update_merchant() {
    let app = SignedIn::new().await;
    let netflix = identify("netflix");

    let response = app
        .send(
            Method::PATCH,
            &format!("/family_merchants/{netflix}"),
            &form(&[
                ("family_merchant[name]", "new name"),
                ("family_merchant[color]", "#000000"),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/family_merchants");
    assert_eq!(
        merchant_color(&app.db, "new name").await.as_deref(),
        Some("#000000")
    );
}

#[tokio::test]
async fn update_without_a_website_field_keeps_the_stored_website() {
    let app = SignedIn::new().await;
    let netflix = identify("netflix");
    set_website(&app.db, netflix, "netflix.com").await;

    let response = app
        .send(Method::PATCH, &format!("/family_merchants/{netflix}"), "")
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(
        website_of(&app.db, netflix).await.as_deref(),
        Some("netflix.com")
    );
}

async fn set_website(db: &Db, id: uuid::Uuid, website: &str) {
    sqlx::query("UPDATE merchants SET website_url = $1 WHERE id = $2")
        .bind(website)
        .bind(id)
        .execute(db)
        .await
        .expect("website set");
}

async fn website_of(db: &Db, id: uuid::Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT website_url FROM merchants WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("query")
}

#[tokio::test]
async fn edit_keeps_return_to_in_the_form() {
    let app = SignedIn::new().await;
    let netflix = identify("netflix");

    let response = app
        .get(&format!(
            "/family_merchants/{netflix}/edit?return_to=/merchants/{netflix}"
        ))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(
        count(
            &html,
            &format!("input[type=hidden][name=return_to][value='/merchants/{netflix}']")
        ),
        1
    );
}

#[tokio::test]
async fn update_returns_to_the_given_path() {
    let app = SignedIn::new().await;
    let netflix = identify("netflix");

    let response = app
        .send(
            Method::PATCH,
            &format!("/family_merchants/{netflix}"),
            &form(&[
                ("return_to", &format!("/merchants/{netflix}")),
                ("family_merchant[name]", "new name"),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/merchants/{netflix}"));
}

#[tokio::test]
async fn update_ignores_an_external_return_to() {
    let app = SignedIn::new().await;
    let netflix = identify("netflix");

    for return_to in ["//evil.example", "/\t/evil.example"] {
        let response = app
            .send(
                Method::PATCH,
                &format!("/family_merchants/{netflix}"),
                &form(&[
                    ("return_to", return_to),
                    ("family_merchant[name]", "new name"),
                ]),
            )
            .await;

        assert_eq!(status(&response), StatusCode::FOUND);
        assert_eq!(location(&response), "/family_merchants");
    }
}

#[tokio::test]
async fn should_destroy_merchant() {
    let app = SignedIn::new().await;
    let before = family_merchant_count(&app.db).await;

    let response = app
        .send(
            Method::DELETE,
            &format!("/family_merchants/{}", identify("netflix")),
            "",
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/family_merchants");
    assert_eq!(family_merchant_count(&app.db).await, before - 1);
}

#[tokio::test]
#[ignore = "needs DS::MerchantSelect's option markup for the json html field (pickers are not reachable)"]
async fn should_create_merchant_as_json() {
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::POST,
            "/family_merchants.json",
            &form(&[("family_merchant[name]", "Quick Merchant")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::CREATED);
    let json: serde_json::Value = serde_json::from_str(&body(response).await).expect("json");
    assert_eq!(json["name"], "Quick Merchant");
    let id = json["id"].as_str().expect("id");
    let html = json["html"].as_str().expect("html");
    assert!(html.contains("data-merchant-select-target=\"option\""));
    assert!(html.contains(id));
}

#[tokio::test]
async fn should_return_json_validation_errors_for_duplicate_merchant_name() {
    let app = SignedIn::new().await;
    let before = family_merchant_count(&app.db).await;

    let response = app
        .send(
            Method::POST,
            "/family_merchants.json",
            &form(&[("family_merchant[name]", "Netflix")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(family_merchant_count(&app.db).await, before);
    let json: serde_json::Value = serde_json::from_str(&body(response).await).expect("json");
    assert!(
        json["errors"]
            .as_array()
            .is_some_and(|errors| !errors.is_empty())
    );
}

#[tokio::test]
async fn renders_html_not_turbo_stream_for_duplicate_merchant_name_when_submitted_like_a_turbo_form()
 {
    let app = SignedIn::new().await;
    let before = family_merchant_count(&app.db).await;

    let response = app
        .send_with(
            Method::POST,
            "/family_merchants",
            &form(&[("family_merchant[name]", "Netflix")]),
            &[(
                axum::http::header::ACCEPT,
                "text/vnd.turbo-stream.html, text/html, application/xhtml+xml",
            )],
        )
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.headers()[axum::http::header::CONTENT_TYPE]
            .to_str()
            .expect("text"),
        "text/html; charset=utf-8"
    );
    assert_eq!(family_merchant_count(&app.db).await, before);
    assert!(body(response).await.contains("Netflix"));
}

#[tokio::test]
async fn merge_renders_the_family_merchants_as_sources() {
    let app = SignedIn::new().await;

    let response = app.get("/family_merchants/merge").await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(count(&html, "input[name='source_ids[]']"), 3);
}

#[tokio::test]
async fn perform_merge_moves_transactions_to_the_target_and_deletes_the_sources() {
    let app = SignedIn::new().await;
    let db: &Db = &app.db;
    let target = identify("netflix");
    let source = identify("amazon");
    let transaction = identify("one");
    sqlx::query("UPDATE transactions SET merchant_id = $1 WHERE id = $2")
        .bind(source)
        .bind(transaction)
        .execute(db)
        .await
        .expect("merchant set");

    let response = app
        .send(
            Method::POST,
            "/family_merchants/perform_merge",
            &form(&[
                ("target_id", &target.to_string()),
                ("source_ids[]", &source.to_string()),
            ]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/family_merchants");
    let merged: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT merchant_id FROM transactions WHERE id = $1")
            .bind(transaction)
            .fetch_one(db)
            .await
            .expect("transaction found");
    assert_eq!(merged, Some(target));
    assert_eq!(family_merchant_count(db).await, 2);
}

#[tokio::test]
async fn merchants_index_page_snapshot() {
    let app = SignedIn::new().await;

    let html = body(app.get("/family_merchants").await).await;

    insta::assert_snapshot!("merchants_index", common::redact_volatile(&html));
}
