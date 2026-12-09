//! Port of Sure's `test/models/tag_test.rb`.
//!
//! Skipped: "replace and destroy keeps the moved rows when the source taggings were loaded
//! first". It guards against Rails' in-memory `taggings` association going stale before
//! `destroy!`. Rust has no such cache: the moves and the delete are SQL statements.

mod common;

use std::collections::HashSet;

use common::*;
use feat_taxonomy::models::tag::{self, TagForm, UNTAGGED_FILTER_VALUE};
use feat_taxonomy::models::tagging;
use kernel::db::Db;
use kernel::models::Tag;
use uuid::Uuid;

async fn tag_ids_of(db: &Db, transaction_id: Uuid) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1",
    )
    .bind(transaction_id)
    .fetch_all(db)
    .await
    .expect("taggings listed");
    ids.sort();
    ids
}

async fn tagging_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM taggings")
        .fetch_one(db)
        .await
        .expect("count")
}

async fn tag_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tags")
        .fetch_one(db)
        .await
        .expect("count")
}

/// Inserts a tagging whose `taggable_type` is NULL (or ''), as the unique index sees them.
async fn insert_untyped_tagging(
    db: &Db,
    tag_id: Uuid,
    taggable_id: Uuid,
    taggable_type: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO taggings (tag_id, taggable_id, taggable_type, created_at, updated_at) \
         VALUES ($1, $2, $3, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc'))",
    )
    .bind(tag_id)
    .bind(taggable_id)
    .bind(taggable_type)
    .execute(db)
    .await
    .expect("tagging inserted");
}

#[tokio::test]
async fn replace_and_destroy_moves_the_tag_and_tags_nothing_twice() {
    let db = fixture_db().await;
    let family = dylan_family();
    let old_tag = label("one");
    let new_tag = label("two");

    // The fixture transaction already carries both tags; this one carries only the tag being
    // replaced.
    let already_tagged = label("one");
    let moved = label("transfer_out");
    tagging::create(&db, old_tag, "Transaction", moved)
        .await
        .expect("tagged");
    let tags_before = tag_count(&db).await;
    let taggings_before = tagging_count(&db).await;

    tag::replace_and_destroy(&db, family, old_tag, Some(new_tag))
        .await
        .expect("replaced");

    assert_eq!(tag_count(&db).await, tags_before - 1);
    assert_eq!(tagging_count(&db).await, taggings_before - 1);
    assert_eq!(tag_ids_of(&db, already_tagged).await, vec![new_tag]);
    assert_eq!(tag_ids_of(&db, moved).await, vec![new_tag]);
}

#[tokio::test]
async fn replace_and_destroy_skips_a_row_with_no_taggable_type_that_the_replacement_already_has() {
    let db = fixture_db().await;
    let old_tag = label("one");
    let new_tag = label("two");
    let taggable = label("transfer_out");
    insert_untyped_tagging(&db, old_tag, taggable, None).await;
    insert_untyped_tagging(&db, new_tag, taggable, None).await;

    tag::replace_and_destroy(&db, dylan_family(), old_tag, Some(new_tag))
        .await
        .expect("replaced");

    let remaining: Vec<Uuid> =
        sqlx::query_scalar("SELECT tag_id FROM taggings WHERE taggable_id = $1")
            .bind(taggable)
            .fetch_all(&*db)
            .await
            .expect("taggings listed");
    assert_eq!(remaining, vec![new_tag]);
}

#[tokio::test]
async fn ids_with_transactions_lists_only_the_given_tags_that_are_on_a_transaction() {
    let db = fixture_db().await;

    let ids = tag::ids_with_transactions(
        &db,
        dylan_family(),
        &[label("one"), label("two"), label("three")],
    )
    .await
    .expect("lookup");

    assert_eq!(ids, HashSet::from([label("one"), label("two")]));
    assert_eq!(
        tag::ids_with_transactions(&db, empty_family(), &[label("one")])
            .await
            .expect("lookup"),
        HashSet::new()
    );
    assert_eq!(
        tag::ids_with_transactions(&db, dylan_family(), &[])
            .await
            .expect("lookup"),
        HashSet::new()
    );
}

#[tokio::test]
async fn replace_and_destroy_treats_a_missing_and_an_empty_taggable_type_as_the_same_object() {
    let db = fixture_db().await;
    let old_tag = label("one");
    let new_tag = label("two");
    let taggable = label("transfer_out");
    insert_untyped_tagging(&db, old_tag, taggable, None).await;
    insert_untyped_tagging(&db, new_tag, taggable, Some("")).await;

    tag::replace_and_destroy(&db, dylan_family(), old_tag, Some(new_tag))
        .await
        .expect("replaced");

    let remaining: Vec<Uuid> =
        sqlx::query_scalar("SELECT tag_id FROM taggings WHERE taggable_id = $1")
            .bind(taggable)
            .fetch_all(&*db)
            .await
            .expect("taggings listed");
    assert_eq!(remaining, vec![new_tag]);
}

#[tokio::test]
async fn rejects_the_reserved_untagged_filter_sentinel_as_a_name() {
    let db = fixture_db().await;

    let error = tag::create(
        &db,
        dylan_family(),
        TagForm {
            name: UNTAGGED_FILTER_VALUE,
            color: Some("#e99537"),
        },
    )
    .await
    .expect_err("the sentinel is reserved");

    assert!(
        error
            .full_messages()
            .contains(&"Name is reserved".to_string())
    );
}

#[tokio::test]
async fn filter_value_returns_the_sentinel_for_the_synthetic_untagged_tag_and_the_name_for_real_tags()
 {
    let db = fixture_db().await;
    let trips = Tag::find(&db, dylan_family(), label("one"))
        .await
        .expect("query")
        .expect("tag exists");

    assert_eq!(tag::untagged_filter_value(), "__untagged__");
    assert_eq!(
        tag::filter_value(&trips),
        trips.name.as_deref().expect("named")
    );
}
