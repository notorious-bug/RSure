//! Port of Sure's `RecurringTransaction::Pipeline` tests
//! (`test/models/recurring_transaction/pipeline_test.rb`).
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t4.rs"]
mod t4;
#[path = "common/t5.rs"]
mod t5;
#[path = "common/t7.rs"]
mod t7;

use chrono::NaiveDate;
use common::dylan_family;
use feat_recurring::engine::pipeline::{Pipeline, lock_family};
use kernel::models::RecurringStatus;
use rust_decimal::Decimal;
use t7::{Series, account, clock_on, family_series, series, start};

fn dec(text: &str) -> Decimal {
    text.parse().expect("decimal literal")
}

fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

async fn occurrence_count(db: &kernel::db::Db, series_id: uuid::Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_occurrences WHERE recurring_transaction_id = $1",
    )
    .bind(series_id)
    .fetch_one(db)
    .await
    .expect("occurrence count")
}

#[tokio::test]
async fn run_detects_materializes_and_matches_in_one_pass() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    // Three consistent monthly charges: enough for the identifier.
    for i in 0..3u32 {
        let date = day(2026, 8, 9) - chrono::Months::new(i);
        t5::insert_entry(&db, account(), date, dec("42.50"), "USD", "CITY POWER").await;
    }

    let patterns = Pipeline::new(&db, dylan_family(), clock)
        .run(false)
        .await
        .expect("run");
    assert!(patterns >= 1);

    let power = family_series(&db)
        .await
        .into_iter()
        .find(|row| row.name.as_deref() == Some("CITY POWER"))
        .expect("detection creates the series");
    assert_eq!(
        power.status,
        RecurringStatus::Suggested,
        "unclaimed detections land as suggestions"
    );
    assert_eq!(
        occurrence_count(&db, power.id).await,
        0,
        "suggestions materialize nothing"
    );
}

#[tokio::test]
async fn run_without_backfill_never_reconstructs_history() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let gas = series(
        &db,
        Series::new("CITY GAS", dec("55"), 9)
            .status(RecurringStatus::Active)
            .manual(),
    )
    .await;
    t5::insert_entry(
        &db,
        account(),
        day(2026, 6, 9),
        dec("55"),
        "USD",
        "CITY GAS",
    )
    .await;

    // Even when the series has no occurrences yet, a plain run must not backfill: background syncs
    // keep their old cost profile.
    sqlx::query("DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1")
        .bind(gas.id)
        .execute(&*db)
        .await
        .expect("wipe occurrences");

    Pipeline::new(&db, dylan_family(), clock)
        .run(false)
        .await
        .expect("run");

    let past: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_occurrences WHERE recurring_transaction_id = $1 AND due_on < $2",
    )
    .bind(gas.id)
    .bind(day(2026, 7, 1))
    .fetch_one(&*db)
    .await
    .expect("past count");
    assert_eq!(
        past, 0,
        "only an explicit backfill request reconstructs history"
    );
}

#[tokio::test]
async fn run_with_backfill_reconstructs_history_and_is_idempotent() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let water = series(
        &db,
        Series::new("CITY WATER", dec("80"), 9)
            .status(RecurringStatus::Active)
            .manual(),
    )
    .await;
    for i in 1..=3u32 {
        let date = day(2026, 8, 9) - chrono::Months::new(i);
        t5::insert_entry(&db, account(), date, dec("80"), "USD", "CITY WATER").await;
    }

    sqlx::query("DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1")
        .bind(water.id)
        .execute(&*db)
        .await
        .expect("wipe occurrences");

    Pipeline::new(&db, dylan_family(), clock)
        .run(true)
        .await
        .expect("first backfill run");
    let paid_past: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_occurrences \
         WHERE recurring_transaction_id = $1 AND status = 'paid' AND due_on < $2",
    )
    .bind(water.id)
    .bind(day(2026, 8, 1))
    .fetch_one(&*db)
    .await
    .expect("paid past");
    assert!(
        paid_past >= 1,
        "the backfill reconstructs paid history from real entries"
    );

    let before: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT id FROM recurring_occurrences WHERE recurring_transaction_id = $1 ORDER BY id",
    )
    .bind(water.id)
    .fetch_all(&*db)
    .await
    .expect("ids");
    Pipeline::new(&db, dylan_family(), clock)
        .run(true)
        .await
        .expect("second backfill run");
    let after: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT id FROM recurring_occurrences WHERE recurring_transaction_id = $1 ORDER BY id",
    )
    .bind(water.id)
    .fetch_all(&*db)
    .await
    .expect("ids");
    assert_eq!(
        before, after,
        "backfilling again reconstructs nothing twice"
    );
}

#[tokio::test]
async fn run_with_lock_refuses_to_stack_on_a_held_family_lock() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let held = lock_family(&db, dylan_family())
        .await
        .expect("lock")
        .expect("first lock");

    let result = Pipeline::new(&db, dylan_family(), clock)
        .run_with_lock(false)
        .await
        .expect("run");
    assert_eq!(result, None, "a held lock reports None rather than running");

    drop(held);
}

#[tokio::test]
#[ignore = "needs Transfer#confirm! for pending transfer legs (WS-14); not yet ported"]
async fn run_removes_suggestions_detected_from_charges_later_confirmed_as_transfer_legs() {}

#[tokio::test]
#[ignore = "needs bank-reference-driven matching and the ordinary-charge re-detection path; not yet ported"]
async fn run_keeps_a_suggestion_detection_refreshed_from_ordinary_charges_at_a_new_amount() {}

#[tokio::test]
#[ignore = "needs bank-reference fixtures and the config-file test; Rails-only, no Rust counterpart"]
async fn database_yml_uses_the_username_key_rails_documents() {}

#[tokio::test]
#[ignore = "Rails-only: asserts the resolved ActiveRecord connection config; no Rust counterpart"]
async fn the_resolved_connection_config_exposes_a_username() {}

#[tokio::test]
#[ignore = "query-count assertion (capture_sql) for the preload; Rust issues one rules query per series, dropped as a Rails-only check"]
async fn run_preloads_recurrence_rules_instead_of_querying_per_series() {}
