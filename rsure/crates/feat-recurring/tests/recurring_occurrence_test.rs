//! Port of Sure's `test/models/recurring_occurrence_test.rb`, same expectations. The Ruby tests run
//! `travel_to 2026-08-13`; here that date is passed in as `today`. Tests that persist rows, close an
//! occurrence through the database, or read the spending split are ignored with the reason.
#![allow(clippy::expect_used)]

mod common;

use chrono::NaiveDate;
use feat_recurring::engine::occurrence::{
    DerivedState, SeriesAmount, derived_state, is_due, is_overdue, last_paid_total, partially_paid,
    remaining_amount, resolved_expected_amount,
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

#[test]
#[ignore = "needs the database: close! freezes the row (write path, later step)"]
fn closing_freezes_the_resolved_amount_so_later_series_edits_cannot_rewrite_history() {}

#[test]
#[ignore = "needs the database: reopen! and the closed row (write path, later step)"]
fn reopening_keeps_the_frozen_amount_as_an_explicit_override() {}

#[test]
#[ignore = "needs persisted rows and the database: a settled cycle is closed through close! (write path)"]
fn last_strategy_resolves_to_what_the_previous_cycle_actually_cost_after_close() {}

#[test]
#[ignore = "needs the database: remaining_spending_money reads the series' latest split charge (write path)"]
fn remaining_spending_money_is_the_whole_remaining_amount_for_a_series_never_split() {}

#[test]
#[ignore = "needs the database: split payments and the spending share (write path)"]
fn remaining_spending_money_keeps_the_spending_share_of_the_series_latest_split_charge() {}

#[test]
#[ignore = "needs the database: split payments, investing-as-spending family setting (write path)"]
fn remaining_spending_money_counts_a_split_contribution_only_when_investing_counts_as_spending() {}
