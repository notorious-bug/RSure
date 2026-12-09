//! Port of Sure's `test/controllers/tags_controller_test.rb`.
//!
//! Skipped (single user, so Sure's role checks have nothing to check):
//! - "guest cannot create tag", "guest cannot destroy tag", "member can create tag".
//!
//! Ignored until the tag picker's option markup is reachable from the taxonomy routes:
//! "should create tag as json" (its `html` field is `DS::TagSelect` option markup).

mod common;

use axum::http::{Method, StatusCode};
use common::signed_in::{SignedIn, body, form, location, status};
use common::*;
use feat_taxonomy::models::tag::{self, TagForm};
use kernel::test_support::{capture_sql, identify};

#[tokio::test]
async fn should_get_index() {
    let app = SignedIn::new().await;

    let response = app.get("/tags").await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    for tag in tag::list(&app.db, dylan_family())
        .await
        .expect("tags listed")
    {
        assert_eq!(count(&html, &format!("#tag_{}", tag.id)), 1);
    }
}

#[tokio::test]
async fn index_offers_the_deletion_dialog_only_for_tags_on_transactions_without_a_query_per_tag() {
    let app = SignedIn::new().await;
    let used = identify("one");
    let unused = identify("three");

    // Each capture follows a write, which clears the query cache tests keep across requests.
    tag::create(
        &app.db,
        dylan_family(),
        TagForm {
            name: "Unused A",
            color: None,
        },
    )
    .await
    .expect("tag created");
    let (_, queries_with_few) = capture_sql(app.get("/tags")).await;
    for i in 1..=3 {
        tag::create(
            &app.db,
            dylan_family(),
            TagForm {
                name: &format!("Unused {i}"),
                color: None,
            },
        )
        .await
        .expect("tag created");
    }
    let (response, queries_with_more) = capture_sql(app.get("/tags")).await;

    assert_eq!(status(&response), StatusCode::OK);
    assert_eq!(queries_with_few.len(), queries_with_more.len());
    let html = body(response).await;
    assert_eq!(
        count(
            &html,
            &format!("#tag_{used} a[href='/tags/{used}/deletions/new']")
        ),
        1
    );
    assert_eq!(
        count(
            &html,
            &format!("#tag_{unused} form[action='/tags/{unused}']")
        ),
        1
    );
    assert_eq!(
        count(
            &html,
            &format!("#tag_{unused} a[href='/tags/{unused}/deletions/new']")
        ),
        0
    );
}

#[tokio::test]
async fn should_get_new() {
    let app = SignedIn::new().await;

    let response = app.get("/tags/new").await;

    assert_eq!(status(&response), StatusCode::OK);
}

#[tokio::test]
async fn should_create_tag() {
    let app = SignedIn::new().await;
    let before = tag::list(&app.db, dylan_family())
        .await
        .expect("tags")
        .len();

    let response = app
        .send(Method::POST, "/tags", &form(&[("tag[name]", "Test Tag")]))
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/tags");
    let after = tag::list(&app.db, dylan_family())
        .await
        .expect("tags")
        .len();
    assert_eq!(after, before + 1);
    let html = body(app.get("/tags").await).await;
    assert!(
        html.contains("Tag created"),
        "the notice is shown on the next page"
    );
}

#[tokio::test]
#[ignore = "needs DS::TagSelect's option markup for the json html field (pickers are not reachable)"]
async fn should_create_tag_as_json() {
    let app = SignedIn::new().await;

    let response = app
        .send(
            Method::POST,
            "/tags.json",
            &form(&[("tag[name]", "Quick Tag"), ("tag[color]", "#e99537")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::CREATED);
    let json: serde_json::Value = serde_json::from_str(&body(response).await).expect("json");
    assert_eq!(json["name"], "Quick Tag");
    assert_eq!(json["color"], "#e99537");
    let id = json["id"].as_str().expect("id");
    let html = json["html"].as_str().expect("html");
    assert!(html.contains("data-tag-select-target=\"option\""));
    assert!(html.contains(&format!("data-tag-id=\"{id}\"")));
    assert!(html.contains("data-tag-select-badge"));
}

#[tokio::test]
async fn should_return_json_validation_errors() {
    let app = SignedIn::new().await;
    let before = tag::list(&app.db, dylan_family())
        .await
        .expect("tags")
        .len();

    let response = app
        .send(Method::POST, "/tags.json", &form(&[("tag[name]", "")]))
        .await;

    assert_eq!(status(&response), StatusCode::UNPROCESSABLE_ENTITY);
    let json: serde_json::Value = serde_json::from_str(&body(response).await).expect("json");
    assert!(
        json["errors"]
            .as_array()
            .is_some_and(|errors| !errors.is_empty())
    );
    let after = tag::list(&app.db, dylan_family())
        .await
        .expect("tags")
        .len();
    assert_eq!(after, before);
}

#[tokio::test]
async fn should_get_edit() {
    let app = SignedIn::new().await;

    let response = app.get(&format!("/tags/{}/edit", identify("one"))).await;

    assert_eq!(status(&response), StatusCode::OK);
}

#[tokio::test]
async fn should_update_tag() {
    let app = SignedIn::new().await;
    let tag_id = identify("one");

    let response = app
        .send(
            Method::PATCH,
            &format!("/tags/{tag_id}"),
            &form(&[("tag[name]", "Test Tag")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/tags");
    let html = body(app.get("/tags").await).await;
    assert!(
        html.contains("Tag updated"),
        "the notice is shown on the next page"
    );
}

#[tokio::test]
async fn tags_index_page_snapshot() {
    let app = SignedIn::new().await;

    let html = body(app.get("/tags").await).await;

    insta::assert_snapshot!("tags_index", common::redact_volatile(&html));
}
