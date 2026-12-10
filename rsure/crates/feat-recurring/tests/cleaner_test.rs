//! Port of Sure's Cleaner tests (`cleanup_stale_for`, `remove_old_inactive_transactions` and
//! `retire_transfer_suggestions`) from `test/models/recurring_transaction_test.rb`, with the same
//! fixtures and expectations. Dates are today-relative as in Sure.
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t4.rs"]
mod t4;
#[path = "common/t5.rs"]
mod t5;
#[path = "common/t7.rs"]
mod t7;

use chrono::Duration;
use common::{label, today};
use feat_recurring::engine::cleaner::Cleaner;
use feat_recurring::engine::schedule::Schedule;
use feat_recurring::engine::series::should_be_inactive;
use kernel::models::RecurringStatus;
use rust_decimal::Decimal;
use t7::{Series, account, day_of_month_ago, family_series, months_ago, reload, series, start};

fn dec(text: &str) -> Decimal {
    text.parse().expect("decimal literal")
}

fn cleaner(db: &kernel::db::Db) -> Cleaner<'_> {
    Cleaner::new(db, common::dylan_family(), t5::clock())
}

#[tokio::test]
async fn cleanup_stale_for_marks_inactive_when_no_recent_occurrences() {
    let db = start().await;
    let recurring = series(
        &db,
        Series::new("Amazon Bill", dec("35.99"), 5)
            .merchant(t7::fixture("amazon"))
            .last(months_ago(3))
            .next(months_ago(2)),
    )
    .await;

    cleaner(&db)
        .cleanup_stale_transactions()
        .await
        .expect("cleanup");

    assert_eq!(
        reload(&db, recurring.id).await.status,
        RecurringStatus::Inactive
    );
}

#[tokio::test]
async fn cleaner_does_not_delete_manual_recurring_transactions() {
    let db = start().await;
    let manual = series(
        &db,
        Series::new("Manual Gym", dec("50.00"), 15)
            .manual()
            .status(RecurringStatus::Inactive)
            .last(months_ago(12))
            .next(months_ago(11))
            .count(1),
    )
    .await;
    let auto = series(
        &db,
        Series::new("Auto Gym", dec("30.00"), 10)
            .status(RecurringStatus::Inactive)
            .last(months_ago(12))
            .next(months_ago(11))
            .count(1),
    )
    .await;
    // Set updated_at to be old enough for cleanup.
    let old = t5::now() - Duration::days(365);
    let pool: &kernel::db::Db = &db;
    sqlx::query("UPDATE recurring_transactions SET updated_at = $2 WHERE id = ANY($1)")
        .bind(vec![manual.id, auto.id])
        .bind(old)
        .execute(pool)
        .await
        .expect("updated_at set");

    cleaner(&db)
        .remove_old_inactive_transactions()
        .await
        .expect("remove");

    let remaining: Vec<_> = family_series(&db)
        .await
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert!(remaining.contains(&manual.id));
    assert!(!remaining.contains(&auto.id));
}

#[tokio::test]
async fn cleaner_keeps_a_recurring_transfer_active_when_its_pair_still_occurs() {
    // The seed name rarely matches future occurrences, so pair detection (not name matching) is what
    // keeps a live transfer active past the threshold.
    let db = start().await;
    let rent = series(
        &db,
        Series::new("Transfer to CC", dec("250"), 5)
            .manual()
            .destination(label("credit_card"))
            .last(months_ago(7))
            .next(today() + Duration::days(5)),
    )
    .await;
    let stale = Schedule::from_row(&rent, &[]).expect("schedule");
    assert!(
        should_be_inactive(&rent, &stale, today()),
        "guard sanity: stale last_occurrence_date"
    );

    // A fresh transfer pair this cycle, carrying a different free-text name.
    let date = day_of_month_ago(1, 5);
    let outflow = t5::insert_entry(&db, account(), date, dec("250"), "USD", "rent transfer").await;
    t5::set_transaction_kind(&db, &outflow, "funds_movement").await;
    let inflow = t5::insert_entry(
        &db,
        label("credit_card"),
        date,
        dec("-250"),
        "USD",
        "rent transfer",
    )
    .await;
    t5::set_transaction_kind(&db, &inflow, "funds_movement").await;
    t5::insert_transfer(&db, &inflow, &outflow).await;

    cleaner(&db)
        .cleanup_stale_transactions()
        .await
        .expect("cleanup");
    assert_eq!(reload(&db, rent.id).await.status, RecurringStatus::Active);
}

#[tokio::test]
async fn cleaner_retires_a_recurring_transfer_whose_pair_has_stopped() {
    // No matching Transfer pair: genuinely stale, so it is retired.
    let db = start().await;
    let rent = series(
        &db,
        Series::new("Transfer to CC", dec("250"), 5)
            .manual()
            .destination(label("credit_card"))
            .last(months_ago(7))
            .next(today() + Duration::days(5)),
    )
    .await;

    cleaner(&db)
        .cleanup_stale_transactions()
        .await
        .expect("cleanup");
    assert_eq!(reload(&db, rent.id).await.status, RecurringStatus::Inactive);
}

#[tokio::test]
#[ignore = "needs the create_from_transfer and build_transfer_between helpers; the transfer series path is ported with WS-14's transfer pages"]
async fn cleaner_does_not_let_a_transfer_allocated_to_another_series_keep_a_stale_series_alive() {}

#[tokio::test]
#[ignore = "needs the create_from_transfer and build_transfer_between helpers; the transfer series path is ported with WS-14's transfer pages"]
async fn cleaner_keeps_a_series_alive_on_a_transfer_nothing_else_has_claimed() {}

#[tokio::test]
#[ignore = "needs Transfer#confirm! for the pending transfer legs (WS-14); not yet ported"]
async fn cleaner_removes_a_suggestion_once_every_transaction_it_matches_is_a_confirmed_transfer_leg()
 {
}

#[tokio::test]
#[ignore = "stubs the scan and the row lock; the Rust retire path reloads the row under FOR UPDATE and has no stubbable scan"]
async fn cleaner_keeps_a_suggestion_that_turned_manual_between_its_scan_and_the_row_lock() {}

#[tokio::test]
#[ignore = "needs Transfer#confirm! and unlinking for the pending transfer legs (WS-14); not yet ported"]
async fn cleaners_retirement_leaves_the_bill_detectable_again_once_the_transfers_are_unlinked() {}

#[tokio::test]
#[ignore = "needs Transfer#confirm! for the pending transfer legs (WS-14); not yet ported"]
async fn cleaner_keeps_a_suggestion_detection_attributes_to_this_runs_charges() {}

#[tokio::test]
#[ignore = "needs Transfer#confirm! and unlinking for the pending transfer legs (WS-14); not yet ported"]
async fn cleaner_keeps_a_suggestion_whose_transfer_was_unlinked_before_it_took_the_lock() {}

#[tokio::test]
#[ignore = "needs Transfer#confirm! for the pending transfer legs (WS-14); not yet ported"]
async fn cleaner_keeps_a_suggestion_while_it_still_matches_an_ordinary_transaction() {}

#[tokio::test]
#[ignore = "needs Transfer#confirm! for the pending transfer legs (WS-14); not yet ported"]
async fn cleaner_leaves_a_suggestion_the_user_confirmed_while_it_was_checking() {}

#[tokio::test]
#[ignore = "needs the transfer-shaped suggestion helper; not yet ported"]
async fn cleaner_keeps_a_suggestion_that_matches_nothing() {}

#[tokio::test]
#[ignore = "needs Transfer#confirm! and the transfer-shaped suggestion helper (WS-14); not yet ported"]
async fn cleaner_never_retires_confirmed_manual_or_transfer_series_whose_matches_are_transfer_legs()
{
}
