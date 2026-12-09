//! Port of Sure's `test/controllers/tag/dropdowns_controller_test.rb`.
//!
//! Skipped: the `ensure_tailwind_build` setup. Tailwind is built by WS-01's asset pipeline, not
//! by the Rust test binaries.

mod common;

use axum::http::StatusCode;
use common::signed_in::{SignedIn, body, status};
use common::*;
use feat_taxonomy::models::tagging;
use kernel::db::Db;
use kernel::test_support::identify;
use uuid::Uuid;

/// The transaction behind `entries(:transaction)`, and the tag setup of the test: the transaction
/// carries exactly `tags(:one)`.
async fn tag_only_one(db: &Db, entry_id: Uuid) -> Uuid {
    let transaction_id: Uuid = sqlx::query_scalar("SELECT entryable_id FROM entries WHERE id = $1")
        .bind(entry_id)
        .fetch_one(db)
        .await
        .expect("entry found");
    sqlx::query("DELETE FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1")
        .bind(transaction_id)
        .execute(db)
        .await
        .expect("taggings removed");
    tagging::create(db, identify("one"), "Transaction", transaction_id)
        .await
        .expect("tagged");
    transaction_id
}

#[tokio::test]
async fn lists_the_familys_tags_and_marks_applied_ones() {
    let app = SignedIn::new().await;
    let entry_id = identify("transaction");
    tag_only_one(&app.db, entry_id).await;

    let response = app.get(&format!("/tag/dropdown?entry_id={entry_id}")).await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    let option = format!("tag_option_entry_{entry_id}");
    assert_eq!(
        count(
            &html,
            &format!("#{option}_{}[aria-selected=true]", identify("one"))
        ),
        1
    );
    assert_eq!(
        count(
            &html,
            &format!("#{option}_{}[aria-selected=false]", identify("two"))
        ),
        1
    );
}

#[tokio::test]
async fn does_not_load_another_familys_transaction() {
    let app = SignedIn::for_user("empty").await;
    let other_entry = identify("transaction");

    let response = app
        .get(&format!("/tag/dropdown?entry_id={other_entry}"))
        .await;

    assert_eq!(status(&response), StatusCode::NOT_FOUND);
}
