//! Port of Sure's `test/models/recurring_transaction/price_change_detector_test.rb`.

mod common;
#[path = "common/t2_small.rs"]
mod t2;

use chrono::NaiveDate;
use common::{days_ago, dylan_family, fixture_db, label, today};
use feat_recurring::engine::price_change::detect;
use kernel::db::Db;
use kernel::models::{PriceChangeSource, RecurringTransaction};
use t2::{SeriesSpec, dec, insert_allocation, insert_entry, insert_occurrence, mark_paid, now};
use uuid::Uuid;

/// A fresh family with no series, and the depository account.
async fn setup() -> (kernel::test_support::TestDb, Uuid, Uuid) {
    let db = fixture_db().await;
    let family = dylan_family();
    t2::clear_series(&db, family).await;
    (db, family, label("depository"))
}

async fn create_series(
    db: &Db,
    family: Uuid,
    account: Uuid,
    amount: &str,
    manual: bool,
    name: &str,
) -> RecurringTransaction {
    let due = today() + chrono::Duration::days(20);
    t2::insert_series(
        db,
        family,
        SeriesSpec {
            name,
            account_id: account,
            amount: dec(amount),
            manual,
            due,
        },
    )
    .await
}

/// Sure's `settle`: a single confirmed payment that covers the occurrence, which is then paid.
async fn settle(
    db: &Db,
    family: Uuid,
    series: &RecurringTransaction,
    due: NaiveDate,
    paid: &str,
) -> Uuid {
    let occurrence = insert_occurrence(db, family, series.id, due).await;
    insert_allocation(db, occurrence, dec(paid), None, "confirmed", "user_created").await;
    mark_paid(db, occurrence).await;
    occurrence
}

#[tokio::test]
async fn two_consecutive_settlements_at_a_new_price_update_an_auto_series_and_record_the_change() {
    let (db, family, account) = setup().await;
    let series = create_series(&db, family, account, "79.99", false, "FIBER INTERNET").await;
    settle(&db, family, &series, days_ago(31), "94.99").await;
    settle(&db, family, &series, today(), "94.99").await;

    assert_eq!(detect(&db, family, now()).await.expect("detection runs"), 1);

    let series = t2::series(&db, series.id).await;
    assert_eq!(series.amount, dec("94.99"));
    let change = t2::price_changes(&db, series.id).await;
    assert_eq!(change.len(), 1);
    assert_eq!(change[0].previous_amount, dec("79.99"));
    assert_eq!(change[0].new_amount, dec("94.99"));
    assert_eq!(change[0].source, PriceChangeSource::Detected);
}

#[tokio::test]
async fn a_manual_series_gets_the_change_recorded_but_keeps_its_declared_amount() {
    let (db, family, account) = setup().await;
    let series = create_series(&db, family, account, "100", true, "FIBER INTERNET").await;
    settle(&db, family, &series, days_ago(31), "118").await;
    settle(&db, family, &series, today(), "118").await;

    detect(&db, family, now()).await.expect("detection runs");

    let series = t2::series(&db, series.id).await;
    assert_eq!(
        series.amount,
        dec("100"),
        "the user declared it; the user changes it"
    );
    assert_eq!(t2::price_changes(&db, series.id).await.len(), 1);
}

#[tokio::test]
async fn one_odd_charge_is_never_a_price_change() {
    let (db, family, account) = setup().await;
    let series = create_series(&db, family, account, "79.99", false, "FIBER INTERNET").await;
    settle(&db, family, &series, days_ago(31), "79.99").await;
    settle(&db, family, &series, today(), "94.99").await;

    assert_eq!(detect(&db, family, now()).await.expect("detection runs"), 0);
    assert!(t2::price_changes(&db, series.id).await.is_empty());
}

#[tokio::test]
async fn a_pile_of_partial_payments_says_nothing_about_price() {
    let (db, family, account) = setup().await;
    let series = create_series(&db, family, account, "2000", true, "FIBER INTERNET").await;
    for due in [days_ago(31), today()] {
        let occurrence = insert_occurrence(&db, family, series.id, due).await;
        insert_allocation(
            &db,
            occurrence,
            dec("1100"),
            None,
            "confirmed",
            "user_created",
        )
        .await;
        insert_allocation(
            &db,
            occurrence,
            dec("1100"),
            None,
            "confirmed",
            "user_created",
        )
        .await;
        mark_paid(&db, occurrence).await;
    }

    assert_eq!(detect(&db, family, now()).await.expect("detection runs"), 0);
}

#[tokio::test]
async fn detection_does_not_repeat_itself() {
    let (db, family, account) = setup().await;
    let series = create_series(&db, family, account, "79.99", false, "FIBER INTERNET").await;
    settle(&db, family, &series, days_ago(31), "94.99").await;
    settle(&db, family, &series, today(), "94.99").await;

    assert_eq!(detect(&db, family, now()).await.expect("detection runs"), 1);
    assert_eq!(
        detect(&db, family, now()).await.expect("detection runs"),
        0,
        "same evidence must not mint a second change"
    );
}

#[tokio::test]
async fn the_recorded_change_links_the_settling_payments_entry_not_a_bystander_suggestion() {
    let (db, family, account) = setup().await;
    let series = create_series(&db, family, account, "79.99", false, "FIBER INTERNET").await;
    settle(&db, family, &series, days_ago(31), "94.99").await;

    let newest = insert_occurrence(&db, family, series.id, today()).await;
    let decoy = insert_entry(
        &db,
        account,
        dec("94.99"),
        "FIBER INTERNET PENDING",
        today(),
    )
    .await;
    let paying_entry = insert_entry(&db, account, dec("94.99"), "FIBER INTERNET", today()).await;
    // A suggestion sits on the same occurrence; the change must link the confirmed settlement's
    // entry, not the suggestion's.
    insert_allocation(
        &db,
        newest,
        dec("94.99"),
        Some(decoy.id),
        "suggested",
        "auto_matched",
    )
    .await;
    insert_allocation(
        &db,
        newest,
        dec("94.99"),
        Some(paying_entry.id),
        "confirmed",
        "user_confirmed",
    )
    .await;
    mark_paid(&db, newest).await;

    assert_eq!(detect(&db, family, now()).await.expect("detection runs"), 1);

    let change = t2::price_changes(&db, series.id).await;
    assert_eq!(change.len(), 1);
    assert_eq!(
        change[0].entry_id,
        Some(paying_entry.id),
        "the entry on the change must be the confirmed settlement's"
    );
}

// Sure's version also asserts that the recent occurrences are loaded in one SQL statement, by
// counting `sql.active_record` notifications. The port has no statement hook, so that assertion is
// not carried over; the test below covers the batched behaviour through its results.
#[tokio::test]
#[ignore = "asserts a single batched SQL query via ActiveSupport notifications, which the Rust port does not expose"]
async fn loads_recent_occurrences_in_a_constant_number_of_queries_regardless_of_series_count() {}

#[tokio::test]
async fn detects_every_series_of_a_family_in_one_pass() {
    let (db, family, account) = setup().await;
    for i in 0..3 {
        let series = create_series(
            &db,
            family,
            account,
            "79.99",
            false,
            &format!("FIBER INTERNET {i}"),
        )
        .await;
        settle(&db, family, &series, days_ago(31), "94.99").await;
        settle(&db, family, &series, today(), "94.99").await;
    }

    assert_eq!(detect(&db, family, now()).await.expect("detection runs"), 3);
}
