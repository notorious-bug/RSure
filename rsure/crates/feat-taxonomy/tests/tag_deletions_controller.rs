//! Port of Sure's `test/controllers/tag/deletions_controller_test.rb`.

mod common;

use axum::http::{Method, StatusCode};
use common::signed_in::{SignedIn, form, status};
use common::*;
use feat_taxonomy::models::tag::{self, TagForm};
use feat_taxonomy::models::tagging;
use kernel::db::Db;
use kernel::test_support::identify;
use uuid::Uuid;

async fn tag_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tags")
        .fetch_one(db)
        .await
        .expect("count")
}

async fn tagging_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM taggings")
        .fetch_one(db)
        .await
        .expect("count")
}

/// The tags a transaction carries.
async fn tags_of(db: &Db, transaction_id: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1",
    )
    .bind(transaction_id)
    .fetch_all(db)
    .await
    .expect("taggings listed")
}

#[tokio::test]
async fn should_get_new() {
    let app = SignedIn::new().await;

    let response = app
        .get(&format!("/tags/{}/deletions/new", identify("one")))
        .await;

    assert_eq!(status(&response), StatusCode::OK);
}

#[tokio::test]
async fn create_with_replacement() {
    let app = SignedIn::new().await;
    let db: &Db = &app.db;
    let deleted = identify("one");
    let replacement = identify("two");

    // The fixture transaction already carries both tags, so it must end up with the replacement
    // once; this one only carries the deleted tag.
    let already_tagged = identify("one");
    let moved = identify("transfer_out");
    tagging::create(db, deleted, "Transaction", moved)
        .await
        .expect("tagged");
    let tags_before = tag_count(db).await;
    let taggings_before = tagging_count(db).await;

    let response = app
        .send(
            Method::POST,
            &format!("/tags/{deleted}/deletions"),
            &form(&[("replacement_tag_id", &replacement.to_string())]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::SEE_OTHER);
    assert_eq!(tag_count(db).await, tags_before - 1);
    assert_eq!(tagging_count(db).await, taggings_before - 1);
    assert_eq!(tags_of(db, already_tagged).await, vec![replacement]);
    assert_eq!(tags_of(db, moved).await, vec![replacement]);
}

#[tokio::test]
async fn create_without_replacement() {
    let app = SignedIn::new().await;
    let db: &Db = &app.db;
    let deleted = identify("one");
    let affected: i64 =
        sqlx::query_scalar("SELECT count(*) FROM taggings WHERE tag_id = $1")
            .bind(deleted)
            .fetch_one(db)
            .await
            .expect("count");
    assert!(affected > 0);
    let tags_before = tag_count(db).await;
    let taggings_before = tagging_count(db).await;

    let response = app
        .send(Method::POST, &format!("/tags/{deleted}/deletions"), "")
        .await;

    assert_eq!(status(&response), StatusCode::SEE_OTHER);
    assert_eq!(tag_count(db).await, tags_before - 1);
    assert_eq!(tagging_count(db).await, taggings_before - affected);
}

#[tokio::test]
async fn create_with_invalid_or_cross_family_tag_id_returns_not_found() {
    let app = SignedIn::new().await;
    let db: &Db = &app.db;
    let other_family_tag = tag::create(
        db,
        empty_family(),
        TagForm {
            name: "Other family tag",
            color: None,
        },
    )
    .await
    .expect("tag created");
    let tags_before = tag_count(db).await;

    let response = app
        .send(
            Method::POST,
            &format!("/tags/{}/deletions", other_family_tag.id),
            "",
        )
        .await;

    assert_eq!(status(&response), StatusCode::NOT_FOUND);
    assert_eq!(tag_count(db).await, tags_before);
}

#[tokio::test]
async fn create_with_invalid_replacement_tag_id_returns_not_found() {
    let app = SignedIn::new().await;
    let db: &Db = &app.db;
    let deleted = identify("one");
    let tags_before = tag_count(db).await;

    let response = app
        .send(
            Method::POST,
            &format!("/tags/{deleted}/deletions"),
            &form(&[("replacement_tag_id", "missing")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::NOT_FOUND);
    assert_eq!(tag_count(db).await, tags_before);
}
