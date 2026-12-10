//! Sure's `RecurringOccurrence` (app/models/recurring_occurrence.rb): one expected instance of a
//! recurring obligation. Stored status is `scheduled` plus the terminal `paid`, `skipped` and
//! `missed`. Upcoming, due, overdue and partially paid derive from dates and allocation sums.
//!
//! Pure: no database and no clock. `today` is passed in, and sums of confirmed allocations are
//! passed in by the caller, who reads them from `recurring_allocations`.

use chrono::{Duration, NaiveDate};
use kernel::models::{AmountStrategy, OccurrenceStatus};
use rust_decimal::Decimal;

/// `RecurringOccurrence::DEFAULT_NOTIFY_DAYS`: used when the series leaves its knob NULL.
pub const DEFAULT_NOTIFY_DAYS: i32 = 3;

/// `RecurringOccurrence::DEFAULT_GRACE_DAYS`: used when the series leaves its knob NULL.
pub const DEFAULT_GRACE_DAYS: i32 = 3;

/// `RecurringOccurrence::CLOSE_EPSILON`: payments within a cent of the expected amount count as full.
pub const CLOSE_EPSILON: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// Presentation state of an occurrence. `Closed` carries the terminal status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DerivedState {
    Upcoming,
    Due,
    Overdue,
    Closed(OccurrenceStatus),
}

/// The series fields an occurrence's amount is resolved from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeriesAmount {
    pub amount: Decimal,
    pub strategy: AmountStrategy,
    pub expected_amount_avg: Option<Decimal>,
}

/// `effective_due_on`: a snooze postpones the presented due date, never the schedule.
pub fn effective_due_on(due_on: NaiveDate, snoozed_until: Option<NaiveDate>) -> NaiveDate {
    snoozed_until.map_or(due_on, |snoozed| snoozed.max(due_on))
}

/// `resolved_expected_amount`: the occurrence's own amount when frozen or overridden, else the
/// series' amount under its strategy. `series_amount` overrides what the series says it costs now
/// (a price change pinning what a row claimed before the edit). `last_paid_total` is the previous
/// settled cycle's real charge, see [`last_paid_total`].
pub fn resolved_expected_amount(
    expected_amount: Option<Decimal>,
    series: &SeriesAmount,
    series_amount: Option<Decimal>,
    last_paid_total: Option<Decimal>,
) -> Decimal {
    if let Some(expected) = expected_amount {
        return expected;
    }
    let fallback = series_amount.unwrap_or(series.amount);
    let amount = match series.strategy {
        AmountStrategy::Average => series.expected_amount_avg.unwrap_or(fallback),
        AmountStrategy::Last => last_paid_total.unwrap_or(fallback),
        AmountStrategy::Fixed => fallback,
    };
    amount.abs()
}

/// `last_paid_total`: what the last settled cycle actually cost, from its confirmed allocations.
/// `None` when there is no such cycle or it carried no payment.
pub fn last_paid_total(previous_confirmed_total: Option<Decimal>) -> Option<Decimal> {
    previous_confirmed_total.filter(|total| *total > Decimal::ZERO)
}

/// `derived_state`: stored status for closed rows; for scheduled ones, overdue after the grace
/// period, due inside the notify window, upcoming otherwise. A snooze moves the presented due date.
pub fn derived_state(
    status: OccurrenceStatus,
    due_on: NaiveDate,
    snoozed_until: Option<NaiveDate>,
    notify_days: Option<i32>,
    grace_days: Option<i32>,
    today: NaiveDate,
) -> DerivedState {
    if status != OccurrenceStatus::Scheduled {
        return DerivedState::Closed(status);
    }
    let due = effective_due_on(due_on, snoozed_until);
    let grace = i64::from(grace_days.unwrap_or(DEFAULT_GRACE_DAYS));
    let notify = i64::from(notify_days.unwrap_or(DEFAULT_NOTIFY_DAYS));
    if today > shift(due, grace) {
        DerivedState::Overdue
    } else if today >= shift(due, -notify) {
        DerivedState::Due
    } else {
        DerivedState::Upcoming
    }
}

/// `overdue?`: the state counts only for an active series. A leftover of a paused or ended bill is
/// neither late nor due, while `derived_state` stays raw for the matcher.
pub fn is_overdue(series_active: bool, state: DerivedState) -> bool {
    series_active && state == DerivedState::Overdue
}

/// `due?`: see [`is_overdue`].
pub fn is_due(series_active: bool, state: DerivedState) -> bool {
    series_active && state == DerivedState::Due
}

/// `remaining_amount`: what is still owed, never negative.
pub fn remaining_amount(resolved: Decimal, confirmed: Decimal) -> Decimal {
    (resolved - confirmed).max(Decimal::ZERO)
}

/// `partially_paid?`: some payment in, and less than the expected amount. Exact sum, not tolerance.
pub fn partially_paid(scheduled: bool, confirmed: Decimal, resolved: Decimal) -> bool {
    scheduled && confirmed > Decimal::ZERO && confirmed < resolved
}

/// `overpaid?`: beyond the tolerance band the matcher uses. A payment inside the band is the bill's
/// real amount.
pub fn overpaid(confirmed: Decimal, resolved: Decimal, tolerance_pct: Decimal) -> bool {
    let band = resolved * (tolerance_pct / Decimal::from(100));
    let threshold = band.max(CLOSE_EPSILON);
    confirmed > resolved + threshold
}

/// `remaining_spending_money`: the remaining amount times the series' spending share, rounded to the
/// currency's precision. `share` is `None` for a series never split (all spending).
pub fn remaining_spending(remaining: Decimal, share: Option<Decimal>, currency_dp: u32) -> Decimal {
    let share = share.unwrap_or(Decimal::ONE);
    kernel::money::round(remaining * share, currency_dp)
}

fn shift(date: NaiveDate, days: i64) -> NaiveDate {
    Duration::try_days(days)
        .and_then(|delta| date.checked_add_signed(delta))
        .unwrap_or(date)
}
