//! Port of Sure's Cleaner tests (`cleanup_stale_for`, `remove_old_inactive_transactions` and
//! `retire_transfer_suggestions`) from `test/models/recurring_transaction_test.rb`, with the same
//! fixtures and expectations. Dates are today-relative as in Sure.
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t3b.rs"]
mod t3b;
#[path = "common/t4.rs"]
mod t4;
#[path = "common/t5.rs"]
mod t5;
#[path = "common/t6.rs"]
mod t6;
#[path = "common/t7.rs"]
mod t7;

use chrono::{Datelike, Duration, NaiveDate};
use common::{label, today};
use feat_recurring::engine::cleaner::{Cleaner, matching_transactions};
use feat_recurring::engine::schedule::Schedule;
use feat_recurring::engine::series::should_be_inactive;
use feat_recurring::engine::series_create;
use kernel::models::{RecurringStatus, RecurringTransaction};
use rust_decimal::Decimal;
use t3b::Leg;
use t7::{
    Series, account, day_of_month_ago, family_series, identifier_on, months_ago, reload, series,
    series_on, start,
};
use uuid::Uuid;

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

// The helpers below follow `transfer_shaped_suggestion`, `pending_transfer_leg_pair` and
// `build_transfer_between` of Sure's recurring_transaction_test.rb.

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

/// `travel_to Date.new(2026, 8, 10)`.
fn august_10() -> NaiveDate {
    d(2026, 8, 10)
}

fn cleaner_on(db: &kernel::db::Db, day: NaiveDate) -> Cleaner<'_> {
    Cleaner::new(db, common::dylan_family(), t7::clock_on(day))
}

/// `transfer_shaped_suggestion(status:, manual:, destination_account:, dedup_scope:)`.
async fn transfer_shaped_suggestion(
    db: &kernel::db::Db,
    status: RecurringStatus,
    manual: bool,
    destination: Option<Uuid>,
    dedup: &str,
) -> RecurringTransaction {
    let mut spec = Series::new("Move to savings", dec("500"), 5)
        .status(status)
        .dedup(dedup)
        .count(3)
        .last(d(2026, 8, 5))
        .next(d(2026, 9, 5));
    if manual {
        spec = spec.manual();
    }
    if let Some(destination) = destination {
        spec = spec.destination(destination);
    }
    series_on(db, spec, august_10()).await
}

/// `transfer_shaped_suggestion` with the defaults.
async fn plain_suggestion(db: &kernel::db::Db) -> RecurringTransaction {
    transfer_shaped_suggestion(db, RecurringStatus::Suggested, false, None, "").await
}

/// `Date.new(2026, 8, 5) << months`.
fn august_5_minus(months: u32) -> NaiveDate {
    d(2026, 8, 5)
        .checked_sub_months(chrono::Months::new(months))
        .expect("date in range")
}

/// `pending_transfer_leg_pair(date)`: two ordinary transactions linked by a pending auto-match.
async fn pending_transfer_leg_pair(db: &kernel::db::Db, date: NaiveDate) -> Uuid {
    t3b::add_transfer(
        db,
        &Leg::new(account(), date, dec("500"), "Move to savings"),
        &Leg::new(label("connected"), date, dec("-500"), "Move from checking"),
        "pending",
    )
    .await
}

async fn pending_pairs(db: &kernel::db::Db, count: u32) -> Vec<Uuid> {
    let mut transfers = Vec::new();
    for month in 0..count {
        transfers.push(pending_transfer_leg_pair(db, august_5_minus(month)).await);
    }
    transfers
}

/// `Transfer#confirm!`.
async fn confirm(db: &kernel::db::Db, transfer: Uuid) {
    let mut conn = db.acquire().await.expect("connection");
    feat_transfers::model::confirm(&mut conn, transfer)
        .await
        .expect("transfer confirmed");
}

/// `Transfer#reject!`.
async fn reject(db: &kernel::db::Db, transfer: Uuid) {
    let mut conn = db.acquire().await.expect("connection");
    feat_transfers::model::reject(&mut conn, transfer)
        .await
        .expect("transfer rejected");
}

async fn exists(db: &kernel::db::Db, id: Uuid) -> bool {
    family_series(db).await.iter().any(|row| row.id == id)
}

#[tokio::test]
async fn cleaner_removes_a_suggestion_once_every_transaction_it_matches_is_a_confirmed_transfer_leg()
 {
    let db = start().await;
    let suggestion = plain_suggestion(&db).await;
    let transfers = pending_pairs(&db, 3).await;

    let cleaner = cleaner_on(&db, august_10());
    assert_eq!(
        cleaner.retire_transfer_suggestions(&[]).await.expect("run"),
        0,
        "a pending auto-match leaves the legs as ordinary transactions"
    );
    assert_eq!(
        reload(&db, suggestion.id).await.status,
        RecurringStatus::Suggested
    );

    for transfer in transfers {
        confirm(&db, transfer).await;
    }

    assert_eq!(
        cleaner.retire_transfer_suggestions(&[]).await.expect("run"),
        1
    );
    assert!(
        !exists(&db, suggestion.id).await,
        "deleted, not tombstoned: no dismissal by the user stands behind it"
    );
}

#[tokio::test]
async fn cleaners_retirement_leaves_the_bill_detectable_again_once_the_transfers_are_unlinked() {
    let db = start().await;
    plain_suggestion(&db).await;
    let transfers = pending_pairs(&db, 3).await;
    for transfer in &transfers {
        confirm(&db, *transfer).await;
    }
    cleaner_on(&db, august_10())
        .retire_transfer_suggestions(&[])
        .await
        .expect("run");

    for transfer in &transfers {
        reject(&db, *transfer).await;
    }
    identifier_on(&db, august_10())
        .identify_recurring_patterns()
        .await
        .expect("identify");

    let revived = family_series(&db)
        .await
        .into_iter()
        .find(|row| row.name.as_deref() == Some("Move to savings"));
    assert_eq!(
        revived.map(|row| row.status),
        Some(RecurringStatus::Suggested),
        "the legs are standard again, so detection offers the bill again"
    );
}

#[tokio::test]
async fn cleaner_keeps_a_suggestion_detection_attributes_to_this_runs_charges() {
    let db = start().await;
    let suggestion = plain_suggestion(&db).await;
    for transfer in pending_pairs(&db, 3).await {
        confirm(&db, transfer).await;
    }

    assert_eq!(
        cleaner_on(&db, august_10())
            .retire_transfer_suggestions(&[suggestion.id])
            .await
            .expect("run"),
        0
    );
    assert_eq!(
        reload(&db, suggestion.id).await.status,
        RecurringStatus::Suggested
    );
}

#[tokio::test]
async fn cleaner_keeps_a_suggestion_while_it_still_matches_an_ordinary_transaction() {
    let db = start().await;
    let suggestion = plain_suggestion(&db).await;
    for month in 0..2 {
        let transfer = pending_transfer_leg_pair(&db, august_5_minus(month)).await;
        confirm(&db, transfer).await;
    }
    t5::insert_entry(
        &db,
        account(),
        d(2026, 6, 5),
        dec("500"),
        "USD",
        "Move to savings",
    )
    .await;

    assert_eq!(
        cleaner_on(&db, august_10())
            .retire_transfer_suggestions(&[])
            .await
            .expect("run"),
        0
    );
    assert_eq!(
        reload(&db, suggestion.id).await.status,
        RecurringStatus::Suggested
    );
}

#[tokio::test]
async fn cleaner_keeps_a_suggestion_that_matches_nothing() {
    let db = start().await;
    let suggestion = plain_suggestion(&db).await;

    assert_eq!(
        cleaner_on(&db, august_10())
            .retire_transfer_suggestions(&[])
            .await
            .expect("run"),
        0
    );
    assert_eq!(
        reload(&db, suggestion.id).await.status,
        RecurringStatus::Suggested
    );
}

#[tokio::test]
async fn cleaner_never_retires_confirmed_manual_or_transfer_series_whose_matches_are_transfer_legs()
{
    let db = start().await;
    let active = transfer_shaped_suggestion(&db, RecurringStatus::Active, false, None, "").await;
    let manual =
        transfer_shaped_suggestion(&db, RecurringStatus::Suggested, true, None, "manual").await;
    let transfer_series = transfer_shaped_suggestion(
        &db,
        RecurringStatus::Suggested,
        false,
        Some(label("connected")),
        "",
    )
    .await;
    for transfer in pending_pairs(&db, 3).await {
        confirm(&db, transfer).await;
    }
    let rules = t4::load_rules(&db, transfer_series.id).await;
    assert!(
        !matching_transactions(&db, &transfer_series, &rules)
            .await
            .expect("matches")
            .is_empty(),
        "guard sanity: the transfer series sees the pairs"
    );

    assert_eq!(
        cleaner_on(&db, august_10())
            .retire_transfer_suggestions(&[])
            .await
            .expect("run"),
        0
    );
    assert_eq!(reload(&db, active.id).await.status, RecurringStatus::Active);
    assert_eq!(
        reload(&db, manual.id).await.status,
        RecurringStatus::Suggested
    );
    assert_eq!(
        reload(&db, transfer_series.id).await.status,
        RecurringStatus::Suggested
    );
}

/// `build_transfer_between(source, destination, date)`: a 2000 transfer of plain legs.
async fn transfer_between(db: &kernel::db::Db, destination: Uuid, date: NaiveDate) -> Uuid {
    t3b::plain_transfer(db, account(), destination, date, dec("2000")).await
}

#[tokio::test]
async fn cleaner_does_not_let_a_transfer_allocated_to_another_series_keep_a_stale_series_alive() {
    let db = start().await;
    let today = d(2026, 12, 1);
    let clock = t7::clock_on(today);
    let destination = label("credit_card");
    let stale_transfer = transfer_between(&db, destination, d(2026, 1, 1)).await;
    let stale = series_create::create_from_transfer(&db, clock, stale_transfer)
        .await
        .expect("stale series");
    let live_transfer = transfer_between(&db, destination, d(2026, 1, 2)).await;
    let live = series_create::create_from_transfer(&db, clock, live_transfer)
        .await
        .expect("live series");
    t4::update(&db, clock, stale.id, |row| {
        row.last_occurrence_date = today
            .checked_sub_months(chrono::Months::new(7))
            .expect("date in range");
    })
    .await;
    t4::update(&db, clock, live.id, |row| row.last_occurrence_date = today).await;

    // The stopped series' tolerance window still covers the live series' day.
    let recent = d(2026, 11, 2);
    let recent_transfer = transfer_between(&db, destination, recent).await;
    let entry_id = t3b::transfer_legs(&db, recent_transfer).await.0.entry;
    let entry = t5::entry(&db, entry_id).await;
    // Creation generates the current cycle, which can already contain `recent`. This scenario
    // supplies its own occurrence and allocation.
    sqlx::query("DELETE FROM recurring_occurrences WHERE recurring_transaction_id = $1")
        .bind(live.id)
        .execute(&db as &kernel::db::Db)
        .await
        .expect("occurrences cleared");
    let occurrence = t5::insert_occurrence(
        &db,
        common::dylan_family(),
        live.id,
        recent,
        Some(live.amount),
        "scheduled",
    )
    .await;
    t6::link(
        &db,
        occurrence,
        &entry,
        live.amount,
        "confirmed",
        "auto_matched",
        serde_json::json!({}),
    )
    .await;

    let stale_row = reload(&db, stale.id).await;
    let rules = t4::load_rules(&db, stale.id).await;
    assert!(
        matching_transactions(&db, &stale_row, &rules)
            .await
            .expect("matches")
            .iter()
            .any(|matched| matched.id == entry.id)
    );

    cleaner_on(&db, today)
        .cleanup_stale_transactions()
        .await
        .expect("cleanup");

    assert_eq!(
        reload(&db, stale.id).await.status,
        RecurringStatus::Inactive
    );
    assert_eq!(reload(&db, live.id).await.status, RecurringStatus::Active);
}

#[tokio::test]
async fn cleaner_keeps_a_series_alive_on_a_transfer_nothing_else_has_claimed() {
    let db = start().await;
    let destination = label("credit_card");
    let first = transfer_between(&db, destination, d(2026, 1, 1)).await;
    let series = series_create::create_from_transfer(&db, t5::clock(), first)
        .await
        .expect("series");
    t4::update(&db, t5::clock(), series.id, |row| {
        row.last_occurrence_date = months_ago(7);
    })
    .await;
    let beginning_of_last_month = months_ago(1).with_day(1).expect("first of the month");
    transfer_between(&db, destination, beginning_of_last_month).await;

    cleaner(&db)
        .cleanup_stale_transactions()
        .await
        .expect("cleanup");

    assert_eq!(reload(&db, series.id).await.status, RecurringStatus::Active);
}

#[tokio::test]
#[ignore = "Sure stubs the scan so the row it loads is stale; the Rust retire path loads each candidate itself and has no stubbable scan"]
async fn cleaner_keeps_a_suggestion_that_turned_manual_between_its_scan_and_the_row_lock() {}

#[tokio::test]
#[ignore = "Sure stubs lock! to unlink the transfers after the unlocked check; the Rust retire path has no hook between its check and its row lock"]
async fn cleaner_keeps_a_suggestion_whose_transfer_was_unlinked_before_it_took_the_lock() {}

#[tokio::test]
#[ignore = "Sure stubs matches_only_transfer_legs? to confirm the suggestion mid-check; the Rust retire path has no hook between its check and its row lock"]
async fn cleaner_leaves_a_suggestion_the_user_confirmed_while_it_was_checking() {}
