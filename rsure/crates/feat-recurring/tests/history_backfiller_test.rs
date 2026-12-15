//! Port of Sure's `RecurringTransaction::HistoryBackfiller` tests
//! (`test/models/recurring_transaction/history_backfiller_test.rb`).
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t4.rs"]
mod t4;
#[path = "common/t5.rs"]
mod t5;
#[path = "common/t6.rs"]
mod t6;
#[path = "common/t7.rs"]
mod t7;

use chrono::{Datelike, NaiveDate};
use common::dylan_family;
use feat_recurring::engine::frequency_preset::PresetInput;
use feat_recurring::engine::history_backfiller::HistoryBackfiller;
use feat_recurring::engine::occurrence_generator::OccurrenceGenerator;
use kernel::models::RecurringStatus;
use rust_decimal::Decimal;
use t7::{Series, account, clock_on, series_on, start};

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

/// Sure's `create_series(name:, amount:, day_offset:)` called while the clock reads `today`: an active
/// manual bill due `day_offset` days from `today`.
async fn create_series(
    db: &kernel::db::Db,
    today: NaiveDate,
    name: &str,
    amount: &str,
    day_offset: i64,
) -> kernel::models::RecurringTransaction {
    let due = today + chrono::Duration::days(day_offset);
    series_on(
        db,
        Series::new(name, dec(amount), due.day() as i32)
            .status(RecurringStatus::Active)
            .manual()
            .anchor(due)
            .last(due)
            .next(due),
        today,
    )
    .await
}

#[tokio::test]
async fn closes_history_a_real_entry_anchors_and_prunes_the_rest() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let water = create_series(&db, day(2026, 8, 10), "CITY WATER", "80", -1).await;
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
    let water = create_series(&db, day(2026, 8, 10), "CITY WATER", "80", -1).await;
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
    let water = create_series(&db, day(2026, 8, 10), "CITY WATER", "80", -1).await;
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
    let target = create_series(&db, day(2026, 8, 10), "CITY WATER", "80", -1).await;
    let other = create_series(&db, day(2026, 8, 10), "CITY GAS", "55", -1).await;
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

/// `series.update!(bank_reference: ...)`.
async fn set_bank_reference(db: &kernel::db::Db, series_id: uuid::Uuid, reference: &str) {
    t4::update(db, clock_on(day(2026, 8, 10)), series_id, |row| {
        feat_recurring::engine::series::set_bank_reference(row, reference);
    })
    .await;
}

/// `create_entry(amount:, date:, name:, notes:)` on the depository account.
async fn entry_with_notes(
    db: &kernel::db::Db,
    amount: &str,
    date: NaiveDate,
    name: &str,
    notes: &str,
) -> kernel::models::Entry {
    t6::charge(db, t6::Charge::new(dec(amount), date, name).notes(notes)).await
}

async fn allocations_of_entries(
    db: &kernel::db::Db,
    entries: &[uuid::Uuid],
) -> Vec<(uuid::Uuid, uuid::Uuid, rust_decimal::Decimal)> {
    sqlx::query_as(
        "SELECT entry_id, recurring_occurrence_id, allocated_amount FROM recurring_allocations \
         WHERE entry_id = ANY($1) ORDER BY entry_id",
    )
    .bind(entries)
    .fetch_all(db)
    .await
    .expect("allocations of the entries")
}

#[tokio::test]
async fn a_variable_amount_bill_with_a_bank_reference_keeps_its_history_instead_of_being_pruned() {
    let db = start().await;
    let clock = clock_on(day(2026, 8, 10));
    let water = create_series(&db, day(2026, 8, 10), "CITY WATER", "80", -1).await;
    set_bank_reference(&db, water.id, "VN 4711").await;
    entry_with_notes(
        &db,
        "131.40",
        day(2026, 7, 9),
        "CITY WATER",
        "VN 4711 Abschlag",
    )
    .await;
    entry_with_notes(
        &db,
        "52.10",
        day(2026, 6, 9),
        "CITY WATER",
        "VN 4711 Abschlag",
    )
    .await;

    HistoryBackfiller::new(&db, dylan_family(), clock, 4)
        .run()
        .await
        .expect("backfill");

    assert!(paid_dates(&db, water.id).await.contains(&day(2026, 7, 9)));
    // Underpaid, so linked but not closed; the point is that it is not pruned.
    let june: uuid::Uuid = sqlx::query_scalar(
        "SELECT id FROM recurring_occurrences WHERE recurring_transaction_id = $1 AND due_on = $2",
    )
    .bind(water.id)
    .bind(day(2026, 6, 9))
    .fetch_one(&*db)
    .await
    .expect("the June occurrence is kept");
    let allocations = t5::allocations_of(&db, june).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].allocated_amount, dec("52.10"));
}

// Live case: a quarterly insurance whose premium dropped 15% for four quarters and then came back,
// every payment carrying the reference.
#[tokio::test]
async fn a_deviating_payment_identified_by_the_reference_is_linked_and_its_occurrence_is_never_pruned()
 {
    let db = start().await;
    let today = day(2026, 11, 11);
    let clock = clock_on(today);
    let insurance = create_series(&db, today, "Home Insurance", "400.00", 0).await;
    set_bank_reference(&db, insurance.id, "POL-04-123456").await;
    t4::update(&db, clock, insurance.id, |row| {
        row.expected_day_of_month = 12;
        row.anchor_date = Some(day(2025, 1, 12));
    })
    .await;
    t4::save_preset(
        &db,
        clock,
        insurance.id,
        &PresetInput {
            preset: "quarterly",
            day_of_month: Some(12),
            second_day_of_month: None,
            weekday: None,
            month_of_year: Some(1),
            interval: None,
            interval_unit: None,
            once_on: None,
        },
    )
    .await;

    let payments = [
        (day(2025, 4, 23), "340.00"),
        (day(2025, 7, 14), "340.00"),
        (day(2025, 10, 13), "340.00"),
        (day(2026, 1, 12), "340.00"),
        (day(2026, 4, 13), "400.00"),
        (day(2026, 7, 13), "400.00"),
        (day(2026, 10, 12), "400.00"),
    ];
    let mut entries = Vec::new();
    for (date, amount) in payments {
        entries.push(
            entry_with_notes(
                &db,
                amount,
                date,
                "Example Insurer",
                "POL-04-123456 Beitrag",
            )
            .await
            .id,
        );
    }

    HistoryBackfiller::new(&db, dylan_family(), clock, 24)
        .run()
        .await
        .expect("backfill");

    assert_eq!(allocations_of_entries(&db, &entries).await.len(), 7);
    assert!(
        occurrence_dates(&db, insurance.id)
            .await
            .contains(&day(2026, 1, 12))
    );
    assert_eq!(
        paid_dates(&db, insurance.id).await.len(),
        7,
        "a payment the reference identified settles its quarter whatever its amount"
    );
    let january: uuid::Uuid = sqlx::query_scalar(
        "SELECT id FROM recurring_occurrences WHERE recurring_transaction_id = $1 AND due_on = $2",
    )
    .bind(insurance.id)
    .bind(day(2026, 1, 12))
    .fetch_one(&*db)
    .await
    .expect("the January occurrence");
    let allocations = t5::allocations_of(&db, january).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].allocated_amount, dec("340.00"));
}

#[tokio::test]
async fn two_reference_payments_around_one_due_date_both_link_to_that_occurrence() {
    let db = start().await;
    let today = day(2026, 11, 11);
    let clock = clock_on(today);
    let energy = create_series(&db, today, "Example Energy", "150", -1).await;
    set_bank_reference(&db, energy.id, "Example").await;
    {
        let rules = t4::load_rules(&db, energy.id).await;
        let series = t4::load(&db, energy.id).await;
        let generator = OccurrenceGenerator::new(&series, &rules).expect("generator");
        let mut conn = db.acquire().await.expect("connection");
        generator
            .backfill(&mut conn, clock, day(2026, 5, 1), today)
            .await
            .expect("backfilled");
    }
    // Due on the 10th: both payments are nearest to the July occurrence.
    let first = entry_with_notes(
        &db,
        "160.00",
        day(2026, 7, 18),
        "Example Energy",
        "Example Abschlag",
    )
    .await;
    let second = entry_with_notes(
        &db,
        "140.00",
        day(2026, 7, 22),
        "Example Energy",
        "Example Abschlag",
    )
    .await;

    HistoryBackfiller::new(&db, dylan_family(), clock, 8)
        .run()
        .await
        .expect("backfill");

    let allocations = allocations_of_entries(&db, &[first.id, second.id]).await;
    assert_eq!(
        allocations.len(),
        2,
        "neither payment of the cycle may be dropped"
    );
    assert_eq!(allocations[0].1, allocations[1].1);
}
