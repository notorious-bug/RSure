//! Port of Sure's `RecurringTransaction::HistoryBackfiller` tests
//! (`test/models/recurring_transaction/history_backfiller_test.rb`).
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
use feat_recurring::engine::history_backfiller::HistoryBackfiller;
use kernel::models::RecurringStatus;
use rust_decimal::Decimal;
use t7::{Series, account, clock_on, series, start};

fn dec(text: &str) -> Decimal {
    text.parse().expect("decimal literal")
}

fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

/// The series' occurrence due dates, and how many of them are paid.
async fn occurrence_dates(db: &kernel::db::Db, series_id: uuid::Uuid) -> Vec<NaiveDate> {
    sqlx::query_scalar("SELECT due_on FROM recurring_occurrences WHERE recurring_transaction_id = $1 ORDER BY due_on")
        .bind(series_id)
        .fetch_all(db)
        .await
        .expect("due dates")
}

async fn paid_dates(db: &kernel::db::Db, series_id: uuid::Uuid) -> Vec<NaiveDate> {
    sqlx::query_scalar(
        "SELECT due_on FROM recurring_occurrences \
         WHERE recurring_transaction_id = $1 AND status = 'paid' ORDER BY due_on",
    )
    .bind(series_id)
    .fetch_all(db)
    .await
    .expect("paid dates")
}

async fn snapshot(db: &kernel::db::Db, series_id: uuid::Uuid) -> (Vec<(NaiveDate, String)>, i64) {
    let rows: Vec<(NaiveDate, String)> = sqlx::query_as(
        "SELECT due_on, status::text FROM recurring_occurrences \
         WHERE recurring_transaction_id = $1 ORDER BY due_on",
    )
    .bind(series_id)
    .fetch_all(db)
    .await
    .expect("snapshot rows");
    let allocations: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_allocations a \
           JOIN recurring_occurrences o ON o.id = a.recurring_occurrence_id \
         WHERE o.recurring_transaction_id = $1",
    )
    .bind(series_id)
    .fetch_one(db)
    .await
    .expect("allocation count");
    (rows, allocations)
}

fn create_water(day_of_month: i32) -> Series<'static> {
    Series::new("CITY WATER", dec("80"), day_of_month)
        .status(RecurringStatus::Active)
        .manual()
}

#[tokio::test]
async fn closes_history_a_real_entry_anchors_and_prunes_the_rest() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let water = series(&db, create_water(9)).await;
    // A four-month window (from Apr 10) materializes May/Jun/Jul; entries cover two of them and May
    // is a gap.
    t5::insert_entry(
        &db,
        account(),
        day(2026, 7, 9),
        dec("80"),
        "USD",
        "CITY WATER",
    )
    .await;
    t5::insert_entry(
        &db,
        account(),
        day(2026, 6, 9),
        dec("80"),
        "USD",
        "CITY WATER",
    )
    .await;

    let pruned = HistoryBackfiller::new(&db, dylan_family(), clock, 4)
        .run()
        .await
        .expect("backfill");

    let paid = paid_dates(&db, water.id).await;
    assert!(paid.contains(&day(2026, 7, 9)));
    assert!(paid.contains(&day(2026, 6, 9)));
    assert!(
        !occurrence_dates(&db, water.id)
            .await
            .contains(&day(2026, 5, 9)),
        "an uncovered past occurrence is deleted, not kept as debt"
    );
    assert!(pruned >= 1);
}

#[tokio::test]
async fn running_twice_is_byte_identical() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let water = series(&db, create_water(9)).await;
    t5::insert_entry(
        &db,
        account(),
        day(2026, 7, 9),
        dec("80"),
        "USD",
        "CITY WATER",
    )
    .await;

    HistoryBackfiller::new(&db, dylan_family(), clock, 3)
        .run()
        .await
        .expect("first run");
    let first = snapshot(&db, water.id).await;

    HistoryBackfiller::new(&db, dylan_family(), clock, 3)
        .run()
        .await
        .expect("second run");
    assert_eq!(snapshot(&db, water.id).await, first);
}

#[tokio::test]
async fn pre_existing_allocations_are_never_touched() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let water = series(&db, create_water(9)).await;
    let past: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO recurring_occurrences \
           (id, recurring_transaction_id, family_id, original_due_on, due_on, currency, status, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $3, 'USD', 'scheduled', now(), now()) RETURNING id",
    )
    .bind(water.id)
    .bind(dylan_family())
    .bind(day(2026, 7, 9))
    .fetch_one(&*db)
    .await
    .expect("July occurrence");
    let entry = t5::insert_entry(
        &db,
        account(),
        day(2026, 7, 9),
        dec("80"),
        "USD",
        "CITY WATER",
    )
    .await;
    let allocation: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO recurring_allocations \
           (id, recurring_occurrence_id, entry_id, allocated_amount, currency, state, source, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, 80, 'USD', 'confirmed', 'user_created', now(), now()) RETURNING id",
    )
    .bind(past)
    .bind(entry.id)
    .fetch_one(&*db)
    .await
    .expect("allocation");

    HistoryBackfiller::new(&db, dylan_family(), clock, 3)
        .run()
        .await
        .expect("backfill");

    let still_there: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM recurring_allocations WHERE id = $1)")
            .bind(allocation)
            .fetch_one(&*db)
            .await
            .expect("exists");
    assert!(still_there);
    let occurrence_there: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM recurring_occurrences WHERE id = $1)")
            .bind(past)
            .fetch_one(&*db)
            .await
            .expect("exists");
    assert!(occurrence_there, "an allocated row survives the prune");
}

#[tokio::test]
async fn series_scope_narrows_generation_and_pruning_to_the_given_series() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let target = series(&db, create_water(9)).await;
    let other = series(
        &db,
        Series::new("CITY GAS", dec("55"), 9)
            .status(RecurringStatus::Active)
            .manual(),
    )
    .await;
    t5::insert_entry(
        &db,
        account(),
        day(2026, 7, 9),
        dec("80"),
        "USD",
        "CITY WATER",
    )
    .await;

    HistoryBackfiller::new(&db, dylan_family(), clock, 3)
        .with_series_scope(vec![target.id])
        .run()
        .await
        .expect("scoped backfill");

    let target_past = occurrence_dates(&db, target.id)
        .await
        .into_iter()
        .filter(|d| *d < day(2026, 8, 1))
        .count();
    assert!(target_past >= 1);
    let other_past = occurrence_dates(&db, other.id)
        .await
        .into_iter()
        .filter(|d| *d < day(2026, 8, 1))
        .count();
    assert_eq!(
        other_past, 0,
        "an unscoped series gains no backfilled history"
    );
}

#[tokio::test]
#[ignore = "needs the bank_reference helper on the series (series.rs set_bank_reference) and the allocation amount check; not yet ported"]
async fn a_variable_amount_bill_with_a_bank_reference_keeps_its_history_instead_of_being_pruned() {}

#[tokio::test]
#[ignore = "needs bank_reference matching and FrequencyPreset; WS-23 frequency presets are a separate port"]
async fn a_deviating_payment_identified_by_the_reference_is_linked_and_its_occurrence_is_never_pruned()
 {
}

#[tokio::test]
#[ignore = "needs bank_reference matching across two payments around one due date; not yet ported"]
async fn two_reference_payments_around_one_due_date_both_link_to_that_occurrence() {}
