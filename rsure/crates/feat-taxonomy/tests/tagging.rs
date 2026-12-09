//! Port of Sure's `test/models/tagging_test.rb`.

mod common;

use common::*;
use feat_taxonomy::models::tagging;

#[tokio::test]
async fn a_tag_cannot_be_applied_twice_to_the_same_transaction() {
    let db = fixture_db().await;

    let error = tagging::create(&db, label("one"), "Transaction", label("one"))
        .await
        .expect_err("the fixture already applies the tag");

    assert!(is_unique_violation(&error), "{error}");
}

// Postgres treats NULLs as distinct in a unique index by default, which would let this duplicate
// through.
#[tokio::test]
async fn a_tag_cannot_be_applied_twice_to_a_taggable_with_no_type() {
    let db = fixture_db().await;
    let insert = || {
        sqlx::query(
            "INSERT INTO taggings (tag_id, taggable_id, taggable_type, created_at, updated_at) \
             VALUES ($1, $2, NULL, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc'))",
        )
        .bind(label("one"))
        .bind(label("transfer_out"))
        .execute(&*db)
    };
    insert().await.expect("first application");

    let error = insert().await.expect_err("the duplicate is refused");

    assert!(
        error
            .as_database_error()
            .and_then(|database| database.code())
            .is_some_and(|code| code == "23505"),
        "{error}"
    );
}

#[tokio::test]
async fn the_same_tag_can_still_be_applied_to_different_transactions() {
    let db = fixture_db().await;
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM taggings")
        .fetch_one(&*db)
        .await
        .expect("count");

    tagging::create(&db, label("one"), "Transaction", label("transfer_out"))
        .await
        .expect("applied");

    let after: i64 = sqlx::query_scalar("SELECT count(*) FROM taggings")
        .fetch_one(&*db)
        .await
        .expect("count");
    assert_eq!(after, before + 1);
}
