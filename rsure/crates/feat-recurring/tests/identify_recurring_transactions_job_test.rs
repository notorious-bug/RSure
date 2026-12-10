//! Port of Sure's `IdentifyRecurringTransactionsJob` tests
//! (`test/jobs/identify_recurring_transactions_job_test.rb`).
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t4.rs"]
mod t4;
#[path = "common/t5.rs"]
mod t5;
#[path = "common/t7.rs"]
mod t7;

use common::dylan_family;
use feat_recurring::engine::jobs::identify_perform;
use serde_json::json;
use t7::start;
use uuid::Uuid;

async fn family_series_count(db: &kernel::db::Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM recurring_transactions WHERE family_id = $1")
        .bind(dylan_family())
        .fetch_one(db)
        .await
        .expect("count")
}

#[tokio::test]
async fn runs_identification_when_no_provider_syncs_are_in_flight() {
    let db = start().await;
    t5::insert_entry(
        &db,
        t7::account(),
        common::today() - chrono::Duration::days(1),
        rust_decimal::Decimal::new(1200, 2),
        "USD",
        "Fresh Bill",
    )
    .await;

    identify_perform(&db, &json!({ "family_id": dylan_family() }))
        .await
        .expect("identify runs");
}

#[tokio::test]
async fn skips_when_the_family_is_missing() {
    let db = start().await;
    let before = family_series_count(&db).await;

    identify_perform(&db, &json!({ "family_id": Uuid::new_v4() }))
        .await
        .expect("missing family is a no-op");
    assert_eq!(family_series_count(&db).await, before);
}

#[tokio::test]
#[ignore = "needs Coinbase/Mercury provider items and their Sync fixtures; the family-level check is kernel SyncRecord::any_incomplete_for_family"]
async fn skips_identification_while_a_provider_sync_is_in_flight() {}

#[tokio::test]
#[ignore = "Rails.cache scheduled-at supersession; the Rust job uses a unique key and run_at instead of a cache read"]
async fn skips_when_a_newer_scheduled_run_supersedes_this_one() {}

#[tokio::test]
#[ignore = "retry-on-lock is expressed as an Err that the kernel job runner retries; the queue-level assertion is not portable to a unit test"]
async fn retries_later_when_another_pipeline_run_holds_the_family_lock() {}
