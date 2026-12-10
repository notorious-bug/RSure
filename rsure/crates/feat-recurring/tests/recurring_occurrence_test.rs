//! Port of Sure's `test/models/recurring_occurrence_test.rb`, same expectations. The Ruby tests run
//! `travel_to 2026-08-13`; here that date is passed in as `today`. The tests that persist rows
//! (closing, reopening, the last strategy, the spending split) run against a fixture database.
#![allow(clippy::expect_used)]

mod common;
#[path = "common/t5.rs"]
mod t5;

use chrono::NaiveDate;
use common::{dylan_family, fixture_db, label, today};
use feat_recurring::engine::occurrence::{
    self as occurrence, DerivedState, SeriesAmount, derived_state, is_due, is_overdue,
    last_paid_total, partially_paid, remaining_amount, resolved_expected_amount,
};
use kernel::models::{AmountStrategy, OccurrenceStatus};
use rust_decimal::Decimal;

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid calendar date")
}

fn dec(text: &str) -> Decimal {
    text.parse().expect("valid decimal literal")
}

/// The Ruby `travel_to Date.new(2026, 8, 13)`.
fn aug_13() -> NaiveDate {
    d(2026, 8, 13)
}

/// `netflix_subscription`: 15.99 a month, fixed.
fn netflix(amount: &str) -> SeriesAmount {
    SeriesAmount {
        amount: dec(amount),
        strategy: AmountStrategy::Fixed,
        expected_amount_avg: None,
    }
}

fn state(due_on: NaiveDate, today: NaiveDate) -> DerivedState {
    derived_state(OccurrenceStatus::Scheduled, due_on, None, None, None, today)
}

#[test]
fn expected_amount_inherits_from_the_series_until_overridden() {
    let series = netflix("15.99");
    assert_eq!(
        resolved_expected_amount(None, &series, None, None),
        dec("15.99")
    );

    // A series price edit reaches every open occurrence with zero sweeps.
    let edited = netflix("18.99");
    assert_eq!(
        resolved_expected_amount(None, &edited, None, None),
        dec("18.99")
    );

    assert_eq!(
        resolved_expected_amount(Some(dec("20")), &edited, None, None),
        dec("20")
    );
    assert_eq!(
        resolved_expected_amount(None, &edited, None, None),
        dec("18.99")
    );
}

#[test]
fn average_strategy_resolves_through_the_series_variance() {
    let series = SeriesAmount {
        amount: dec("15.99"),
        strategy: AmountStrategy::Average,
        expected_amount_avg: Some(dec("15.5")),
    };
    assert_eq!(
        resolved_expected_amount(None, &series, None, None),
        dec("15.5")
    );
}

#[test]
fn last_strategy_resolves_to_what_the_previous_cycle_actually_cost() {
    let series = SeriesAmount {
        amount: dec("15.99"),
        strategy: AmountStrategy::Last,
        expected_amount_avg: None,
    };
    // The previous settled cycle really charged 17.25: 'last' proposes the real charge.
    let settled = last_paid_total(Some(dec("17.25")));
    assert_eq!(
        resolved_expected_amount(None, &series, None, settled),
        dec("17.25"),
        "'last' must propose the real charge, not the old estimate"
    );
}

#[test]
fn last_strategy_ignores_a_paid_cycle_that_carries_no_payments() {
    let series = SeriesAmount {
        amount: dec("15.99"),
        strategy: AmountStrategy::Last,
        expected_amount_avg: None,
    };
    let no_payments = last_paid_total(Some(Decimal::ZERO));
    assert_eq!(
        resolved_expected_amount(None, &series, None, no_payments),
        dec("15.99")
    );
}

#[test]
fn derived_state_walks_upcoming_due_overdue_with_snooze_respected() {
    let today = aug_13();
    assert_eq!(state(d(2026, 8, 20), today), DerivedState::Upcoming);
    assert_eq!(state(d(2026, 8, 15), today), DerivedState::Due);
    assert_eq!(state(d(2026, 8, 11), today), DerivedState::Due);
    assert_eq!(state(d(2026, 8, 5), today), DerivedState::Overdue);

    // Snoozing the overdue row to the 25th presents it as upcoming again.
    let snoozed = derived_state(
        OccurrenceStatus::Scheduled,
        d(2026, 8, 5),
        Some(d(2026, 8, 25)),
        None,
        None,
        today,
    );
    assert_eq!(snoozed, DerivedState::Upcoming);
}

// Nobody is paying a bill that isn't active, so its leftover is neither late nor due. The schedule
// state stays raw: the matcher reads it to keep a late payment able to settle the leftover.
#[test]
fn a_leftover_of_a_bill_that_is_not_active_is_neither_overdue_nor_due() {
    let today = aug_13();
    let overdue = state(d(2026, 8, 5), today);
    let due = state(d(2026, 8, 11), today);
    assert!(is_overdue(true, overdue));
    assert!(is_due(true, due));

    // Paused, inactive and ended series: the leftover is not late, and its raw state stays put.
    assert!(!is_overdue(false, overdue));
    assert_eq!(overdue, DerivedState::Overdue);
    assert!(!is_due(false, due));
    assert_eq!(due, DerivedState::Due);
}

#[test]
fn partial_payment_is_exact_sum_never_tolerance() {
    let resolved = dec("15.99");
    let confirmed = dec("10");

    assert!(partially_paid(true, confirmed, resolved));
    assert_eq!(remaining_amount(resolved, confirmed), dec("5.99"));
}

#[test]
fn the_system_never_sets_missed() {
    // Three months late is overdue; only the user can move it to missed.
    let occurrence = state(d(2026, 5, 13), aug_13());
    assert_eq!(occurrence, DerivedState::Overdue);
}

#[tokio::test]
async fn closing_freezes_the_resolved_amount_so_later_series_edits_cannot_rewrite_history() {
    let db = fixture_db().await;
    let family = dylan_family();
    let series = label("netflix_subscription");
    let occurrence = t5::insert_occurrence(
        &db,
        family,
        series,
        today() + chrono::Duration::days(10),
        None,
        "scheduled",
    )
    .await;

    occurrence::skip(&db, family, occurrence, t5::clock())
        .await
        .expect("skipped");
    t5::set_series_amount(&db, series, t5::dec("99.99")).await;

    let row = t5::occurrence(&db, occurrence).await;
    assert_eq!(row.expected_amount, Some(t5::dec("15.99")));
    let resolved = resolve(&db, &row).await;
    assert_eq!(resolved, t5::dec("15.99"));
}

#[tokio::test]
async fn reopening_keeps_the_frozen_amount_as_an_explicit_override() {
    let db = fixture_db().await;
    let family = dylan_family();
    let series = label("netflix_subscription");
    let occurrence = t5::insert_occurrence(
        &db,
        family,
        series,
        today() + chrono::Duration::days(10),
        None,
        "scheduled",
    )
    .await;
    let clock = t5::clock();

    occurrence::close(
        &db,
        family,
        occurrence,
        OccurrenceStatus::Paid,
        "user",
        clock,
    )
    .await
    .expect("closed");
    let reopened = occurrence::reopen(&db, family, occurrence, clock)
        .await
        .expect("reopened");

    assert_eq!(reopened.status, OccurrenceStatus::Scheduled);
    assert_eq!(reopened.closed_at, None);
    assert_eq!(reopened.expected_amount, Some(t5::dec("15.99")));
}

#[tokio::test]
async fn last_strategy_resolves_to_what_the_previous_cycle_actually_cost_after_close() {
    let db = fixture_db().await;
    let family = dylan_family();
    let series = label("netflix_subscription");
    let clock = t5::clock();
    t5::set_series_strategy(&db, series, "last").await;

    // Expected 15.99, really charged 17.25: inside tolerance, so it closes as
    // actual-replaces-estimate and the frozen expected stays at the estimate.
    let settled = t5::insert_occurrence(
        &db,
        family,
        series,
        today() - chrono::Duration::days(30),
        None,
        "scheduled",
    )
    .await;
    t5::insert_allocation(&db, settled, t5::dec("17.25"), "confirmed", "user_created").await;
    occurrence::close(&db, family, settled, OccurrenceStatus::Paid, "auto", clock)
        .await
        .expect("closed");

    assert_eq!(
        t5::occurrence(&db, settled).await.expected_amount,
        Some(t5::dec("15.99")),
        "the frozen value is the estimate"
    );
    let current = t5::insert_occurrence(
        &db,
        family,
        series,
        today() + chrono::Duration::days(10),
        None,
        "scheduled",
    )
    .await;
    let row = t5::occurrence(&db, current).await;
    assert_eq!(
        resolve(&db, &row).await,
        t5::dec("17.25"),
        "'last' must propose the real charge, not the old estimate"
    );
}

#[tokio::test]
async fn remaining_spending_money_is_the_whole_remaining_amount_for_a_series_never_split() {
    let db = fixture_db().await;
    let family = dylan_family();
    let series = label("netflix_subscription");
    let occurrence = t5::insert_occurrence(
        &db,
        family,
        series,
        today() + chrono::Duration::days(10),
        None,
        "scheduled",
    )
    .await;

    let remaining = occurrence::remaining_spending_money(&db, family, occurrence)
        .await
        .expect("remaining spending money");

    assert_eq!(
        remaining,
        kernel::money::Money::new(t5::dec("15.99"), "USD")
    );
}

// Only the interest of a mortgage instalment is spending; the principal is a transfer to the loan,
// and an excluded part is not counted either.
#[tokio::test]
async fn remaining_spending_money_keeps_the_spending_share_of_the_series_latest_split_charge() {
    let db = fixture_db().await;
    let family = dylan_family();
    let account = label("depository");
    let interest = t5::create_category(&db, family, "Mortgage interest").await;
    let mortgage = t5::series(&db, family, "Mortgage", Some(account), t5::dec("1500")).await;
    t5::set_series_category(&db, mortgage, Some(interest)).await;
    let paid_on = today()
        .checked_sub_months(chrono::Months::new(1))
        .expect("a month ago");
    let payment = t5::pay_bill(
        &db,
        family,
        mortgage,
        account,
        paid_on,
        t5::dec("1500"),
        Some(interest),
    )
    .await;
    t5::split(
        &db,
        &payment,
        &[
            t5::Part {
                category_id: Some(interest),
                ..t5::Part::new("Interest", t5::dec("700"))
            },
            t5::Part {
                category_id: Some(interest),
                excluded: true,
                ..t5::Part::new("Excluded", t5::dec("40"))
            },
            t5::Part {
                kind: Some("funds_movement"),
                ..t5::Part::new("Principal", t5::dec("760"))
            },
        ],
    )
    .await;
    let due = t5::expect_bill(&db, family, mortgage, today(), t5::dec("1500")).await;

    let remaining = occurrence::remaining_spending_money(&db, family, due)
        .await
        .expect("remaining");

    assert_eq!(remaining, kernel::money::Money::new(t5::dec("700"), "USD"));
}

// A charge split into spending and a contribution to an investment account reserves the contribution
// only for a family that counts investing as spending, as IncomeStatement::Totals does.
#[tokio::test]
async fn remaining_spending_money_counts_a_split_contribution_only_when_investing_counts_as_spending()
 {
    let db = fixture_db().await;
    let family = dylan_family();
    let account = label("depository");
    let paid_on = today()
        .checked_sub_months(chrono::Months::new(1))
        .expect("a month ago");

    for (as_spending, expected) in [(true, t5::dec("1000")), (false, t5::dec("200"))] {
        t5::set_investing_is_spending(&db, family, as_spending).await;
        let groceries = t5::create_category(&db, family, &format!("Groceries {as_spending}")).await;
        let bill = t5::series(
            &db,
            family,
            &format!("Groceries and savings {as_spending}"),
            Some(account),
            t5::dec("1000"),
        )
        .await;
        t5::set_series_category(&db, bill, Some(groceries)).await;
        let payment = t5::pay_bill(
            &db,
            family,
            bill,
            account,
            paid_on,
            t5::dec("1000"),
            Some(groceries),
        )
        .await;
        t5::split(
            &db,
            &payment,
            &[
                t5::Part {
                    category_id: Some(groceries),
                    ..t5::Part::new("Groceries", t5::dec("200"))
                },
                t5::Part {
                    kind: Some("investment_contribution"),
                    ..t5::Part::new("Savings", t5::dec("800"))
                },
            ],
        )
        .await;
        let due = t5::expect_bill(&db, family, bill, today(), t5::dec("1000")).await;
        let expected = kernel::money::Money::new(expected, "USD");

        let remaining = occurrence::remaining_spending_money(&db, family, due)
            .await
            .expect("remaining");
        assert_eq!(remaining, expected, "as_spending: {as_spending}");

        let loaded = occurrence::open_bills_due(&db, family, today()..=today())
            .await
            .expect("open bills due")
            .into_iter()
            .find(|row| row.occurrence.id == due)
            .expect("the due occurrence is listed");
        assert_eq!(
            loaded.remaining_spending_money(),
            expected,
            "open_bills_due, as_spending: {as_spending}"
        );
    }
}

async fn resolve(
    db: &kernel::db::Db,
    row: &kernel::models::RecurringOccurrence,
) -> rust_decimal::Decimal {
    let series = t5::series_row(db, row.recurring_transaction_id).await;
    let mut conn = db.acquire().await.expect("connection");
    occurrence::resolve_expected_amount(&mut conn, row, &series)
        .await
        .expect("resolved amount")
}
