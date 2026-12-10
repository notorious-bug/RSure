//! Port of Sure's `test/jobs/generate_recurring_occurrences_job_test.rb`.

mod common;
#[path = "common/t4.rs"]
mod t4;

use feat_recurring::engine::frequency_preset::PresetInput;
use feat_recurring::engine::jobs::{GENERATE_RECURRING_OCCURRENCES_JOB, perform};
use kernel::test_support::capture_sql;
use rust_decimal::Decimal;
use serde_json::json;
use uuid::Uuid;

use common::{dylan_family, fixture_db, label};
use t4::{clock, in_month, load, save_preset};

/// Pending `GenerateRecurringOccurrencesJob` rows, one per family that was fanned out.
async fn enqueued_generate_jobs(db: &kernel::db::Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM rsure_jobs WHERE name = $1 AND state = 'pending'")
        .bind(GENERATE_RECURRING_OCCURRENCES_JOB)
        .fetch_one(db)
        .await
        .expect("count jobs")
}

#[tokio::test]
async fn without_args_enqueues_one_job_per_non_disabled_family() {
    let db = fixture_db().await;
    let expected: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM families WHERE NOT recurring_transactions_disabled",
    )
    .fetch_one(&*db)
    .await
    .expect("count families");

    perform(&db, &json!({})).await.expect("fan out");

    assert_eq!(enqueued_generate_jobs(&db).await, expected);
}

#[tokio::test]
async fn does_nothing_for_an_unknown_family() {
    let db = fixture_db().await;

    perform(&db, &json!({ "family_id": Uuid::new_v4() }))
        .await
        .expect("an unknown family is not an error");
}

#[tokio::test]
async fn generates_occurrences_for_active_recurring_transactions() {
    let db = fixture_db().await;
    let family = dylan_family();
    let series = load(&db, label("netflix_subscription")).await;
    sqlx::query("DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1")
        .bind(series.id)
        .execute(&*db)
        .await
        .expect("clear occurrences");

    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM recurring_occurrences")
        .fetch_one(&*db)
        .await
        .expect("count");
    perform(&db, &json!({ "family_id": family.to_string() }))
        .await
        .expect("generate");
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM recurring_occurrences")
        .fetch_one(&*db)
        .await
        .expect("count");

    assert!(
        after > before,
        "expected at least one occurrence to be generated"
    );
}

#[tokio::test]
async fn does_not_issue_one_recurrence_rules_query_per_active_series_no_n_plus_1() {
    let db = fixture_db().await;
    let family = dylan_family();
    // Ensure at least two active series so an N+1 would be observable.
    let series1 = load(&db, label("netflix_subscription")).await;
    let now = clock(in_month(0, 13)).now;
    let mut series2 = t4::new_row(
        family,
        Some(label("depository")),
        "Second series",
        Decimal::new(999, 2),
        "USD",
        in_month(0, 10),
        now,
    );
    series2.merchant_id = series1.merchant_id;
    t4::create(&db, clock(in_month(0, 13)), &series2, &[]).await;
    save_preset(
        &db,
        clock(in_month(0, 13)),
        series2.id,
        &PresetInput {
            preset: "monthly",
            day_of_month: Some(10),
            ..Default::default()
        },
    )
    .await;

    let active_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_transactions WHERE family_id = $1 AND status = 'active'",
    )
    .bind(family)
    .fetch_one(&*db)
    .await
    .expect("count active");
    assert!(
        active_count >= 2,
        "need at least 2 active series to detect an N+1"
    );

    let ((), queries) = capture_sql(async {
        perform(&db, &json!({ "family_id": family.to_string() }))
            .await
            .expect("generate");
    })
    .await;

    let rule_queries = queries
        .iter()
        .filter(|q| q.contains("recurrence_rules"))
        .count();
    // One query covers every series' rules, so the count stays below the number of series.
    assert!(
        (rule_queries as i64) < active_count,
        "Expected recurrence_rules to be batch-loaded (got {rule_queries} queries for {active_count} series)"
    );
}
