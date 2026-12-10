//! Port of Sure's `test/models/recurring_transaction_amount_edit_test.rb`. A price change means "it
//! costs this much from now on": occurrences resolve their amount from the series live, so an edit
//! must pin what the user was already shown as owed, and leave future dates on the new price.
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t3b.rs"]
mod t3b;

use feat_recurring::engine::allocator::{AllocateInput, Allocator};
use feat_recurring::engine::occurrence;
use feat_recurring::engine::occurrence_generator::OccurrenceGenerator;
use feat_recurring::engine::recurrence_rule::RecurrenceRule;
use feat_recurring::engine::series_create;
use kernel::db::Db;
use kernel::models::{Frequency, RecurringOccurrence, RecurringTransaction};
use rust_decimal::Decimal;
use uuid::Uuid;

/// Sure's `setup`: a monthly rent of 1200 due on the 1st, with its occurrences generated. The first
/// occurrence is already due, and at least one later one is upcoming.
struct Rent {
    series: RecurringTransaction,
    already_due: RecurringOccurrence,
    upcoming: RecurringOccurrence,
}

async fn setup(db: &Db) -> Rent {
    let mut row = t3b::draft(common::dylan_family());
    row.merchant_id = None;
    row.name = Some("Rent".to_owned());
    row.account_id = Some(common::label("depository"));
    row.amount = Decimal::from(1200);
    row.dedup_scope = "amt-edit".to_owned();
    row.expected_day_of_month = 1;
    row.last_occurrence_date = t3b::month_ago_on(2, 1);
    row.next_expected_date = t3b::month_ago_on(0, 1);
    row.manual = false;
    let rules = vec![
        RecurrenceRule {
            frequency: Frequency::Monthly,
            interval: 1,
            day_of_month: Some(1),
            weekday: None,
            weekday_ordinal: None,
            month_of_year: None,
            position: 0,
        }
        .to_row(Uuid::new_v4(), row.id, t3b::clock().now),
    ];
    series_create::create(db, t3b::clock(), &mut row, &rules)
        .await
        .expect("series creates");

    let mut conn = db.acquire().await.expect("connection");
    OccurrenceGenerator::new(&row, &rules)
        .expect("generator builds")
        .generate(&mut conn, t3b::clock(), None)
        .await
        .expect("occurrences generate");
    drop(conn);

    let today = common::today();
    let rows = t3b::occurrences(db, row.id).await;
    let already_due = rows.first().cloned().expect("the series has occurrences");
    assert!(
        already_due.due_on <= today,
        "premise: first row is already due"
    );
    let upcoming = rows
        .iter()
        .find(|occurrence| occurrence.due_on > today)
        .cloned()
        .expect("premise: at least one future row");
    Rent {
        series: row,
        already_due,
        upcoming,
    }
}

async fn reload_occurrence(db: &Db, id: Uuid) -> RecurringOccurrence {
    sqlx::query_as("SELECT * FROM recurring_occurrences WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("occurrence exists")
}

/// `occurrence.resolved_expected_amount`, read from the stored row and its series.
async fn resolved(db: &Db, id: Uuid) -> Decimal {
    let occurrence = reload_occurrence(db, id).await;
    let series = t3b::reload(db, occurrence.recurring_transaction_id).await;
    let mut conn = db.acquire().await.expect("connection");
    occurrence::resolve_expected_amount(&mut conn, &occurrence, &series)
        .await
        .expect("amount resolves")
}

#[tokio::test]
async fn a_price_rise_leaves_what_is_already_due_alone_and_applies_to_future_dates() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let rent = setup(db).await;
    assert_eq!(resolved(db, rent.already_due.id).await, Decimal::from(1200));
    assert_eq!(resolved(db, rent.upcoming.id).await, Decimal::from(1200));

    t3b::update(db, rent.series.id, |row| row.amount = Decimal::from(1300)).await;

    assert_eq!(
        resolved(db, rent.already_due.id).await,
        Decimal::from(1200),
        "an occurrence the user was already shown as owed must not be restated"
    );
    assert_eq!(
        resolved(db, rent.upcoming.id).await,
        Decimal::from(1300),
        "future dates should cost the new amount"
    );
}

#[tokio::test]
async fn the_pin_is_stored_so_a_second_edit_cannot_walk_it_forward() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let rent = setup(db).await;

    t3b::update(db, rent.series.id, |row| row.amount = Decimal::from(1300)).await;
    t3b::update(db, rent.series.id, |row| row.amount = Decimal::from(1400)).await;

    let stored = reload_occurrence(db, rent.already_due.id).await;
    assert_eq!(stored.expected_amount, Some(Decimal::from(1200)));
    assert_eq!(resolved(db, rent.already_due.id).await, Decimal::from(1200));
}

#[tokio::test]
async fn a_price_drop_pins_the_same_way() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let rent = setup(db).await;

    t3b::update(db, rent.series.id, |row| row.amount = Decimal::from(900)).await;

    assert_eq!(resolved(db, rent.already_due.id).await, Decimal::from(1200));
    assert_eq!(resolved(db, rent.upcoming.id).await, Decimal::from(900));
}

#[tokio::test]
async fn editing_something_other_than_the_amount_pins_nothing() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let rent = setup(db).await;

    t3b::update(db, rent.series.id, |row| {
        row.notes = Some("moved to autopay".to_owned());
    })
    .await;

    assert_eq!(
        reload_occurrence(db, rent.already_due.id)
            .await
            .expected_amount,
        None,
        "only a price change should freeze an occurrence's amount"
    );
}

#[tokio::test]
async fn an_occurrence_carrying_a_payment_keeps_the_amount_the_allocator_froze() {
    let test_db = common::fixture_db().await;
    let db = common::db_ref(&test_db);
    let rent = setup(db).await;
    let entry = t3b::add_entry(
        db,
        &t3b::Leg::new(
            common::label("depository"),
            rent.already_due.due_on,
            Decimal::from(300),
            "part",
        ),
    )
    .await
    .entry;
    Allocator::new(rent.series.family_id, rent.already_due.id, t3b::clock())
        .allocate(
            db,
            AllocateInput {
                entry_id: Some(entry),
                amount: Some(Decimal::from(300)),
                ..AllocateInput::default()
            },
        )
        .await
        .expect("the payment allocates");
    assert_eq!(
        reload_occurrence(db, rent.already_due.id)
            .await
            .expected_amount,
        Some(Decimal::from(1200)),
        "premise: allocator froze it"
    );

    t3b::update(db, rent.series.id, |row| row.amount = Decimal::from(1300)).await;

    assert_eq!(resolved(db, rent.already_due.id).await, Decimal::from(1200));
}
