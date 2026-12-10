//! Port of Sure's `test/models/recurring_transaction/schedule_test.rb`, same expectations.
//!
//! Sure's tests are DB-backed where they go through the model (matching_transactions, the instance
//! `calculate_next_expected_date` and the class methods). Here they run on `Schedule` alone, which is
//! the math those model methods delegate to. Each such test notes which model it stands for.
#![allow(clippy::expect_used)]

mod common;

use chrono::{Datelike, NaiveDate};
use feat_recurring::engine::recurrence_rule::RecurrenceRule;
use feat_recurring::engine::schedule::{Schedule, ScheduleError, ScheduleSpec};
use kernel::models::{EndMode, Frequency, WeekendAdjust};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("valid calendar date")
}

fn rule(frequency: Frequency) -> RuleBuilder {
    RuleBuilder {
        frequency,
        interval: 1,
        day_of_month: None,
        weekday: None,
        weekday_ordinal: None,
        month_of_year: None,
    }
}

struct RuleBuilder {
    frequency: Frequency,
    interval: i32,
    day_of_month: Option<i32>,
    weekday: Option<i32>,
    weekday_ordinal: Option<i32>,
    month_of_year: Option<i32>,
}

impl RuleBuilder {
    fn interval(mut self, interval: i32) -> Self {
        self.interval = interval;
        self
    }
    fn day(mut self, day: i32) -> Self {
        self.day_of_month = Some(day);
        self
    }
    fn weekday(mut self, weekday: i32) -> Self {
        self.weekday = Some(weekday);
        self
    }
    fn ordinal(mut self, ordinal: i32) -> Self {
        self.weekday_ordinal = Some(ordinal);
        self
    }
    fn month(mut self, month: i32) -> Self {
        self.month_of_year = Some(month);
        self
    }
    fn build(self) -> RecurrenceRule {
        RecurrenceRule {
            frequency: self.frequency,
            interval: self.interval,
            day_of_month: self.day_of_month,
            weekday: self.weekday,
            weekday_ordinal: self.weekday_ordinal,
            month_of_year: self.month_of_year,
            position: 0,
        }
    }
}

/// Sure's `build_schedule` helper: no expected day, the given rules and end conditions.
fn build_schedule(
    rules: Vec<RecurrenceRule>,
    anchor_date: Option<NaiveDate>,
    weekend_adjust: WeekendAdjust,
    end_mode: EndMode,
    end_on: Option<NaiveDate>,
    end_after_count: Option<i32>,
) -> Result<Schedule, ScheduleError> {
    Schedule::new(ScheduleSpec {
        expected_day_of_month: None,
        rules,
        anchor_date,
        weekend_adjust,
        end_mode,
        end_on,
        end_after_count,
    })
}

fn simple(rules: Vec<RecurrenceRule>) -> Result<Schedule, ScheduleError> {
    build_schedule(rules, None, WeekendAdjust::None, EndMode::Never, None, None)
}

fn monthly_on(day: i32) -> RecurrenceRule {
    rule(Frequency::Monthly).day(day).build()
}

/// A schedule of `expected_day_of_month` with no explicit rules: Sure's `Schedule.new(expected_day_of_month: n)`.
fn legacy(expected_day_of_month: i32) -> Result<Schedule, ScheduleError> {
    Schedule::new(ScheduleSpec {
        expected_day_of_month: Some(expected_day_of_month),
        rules: Vec::new(),
        anchor_date: None,
        weekend_adjust: WeekendAdjust::None,
        end_mode: EndMode::Never,
        end_on: None,
        end_after_count: None,
    })
}

// --- RecurringTransaction.calculate_next_expected_date_from_today ---
// Sure's class method delegates to the legacy shim, so these run it directly.

#[test]
fn from_today_returns_this_months_date_when_the_expected_day_is_still_ahead() -> TestResult {
    let schedule = legacy(20)?;
    assert_eq!(
        schedule.next_occurrence_from_today(d(2026, 8, 13))?,
        Some(d(2026, 8, 20))
    );
    Ok(())
}

#[test]
fn from_today_rolls_to_next_month_when_the_expected_day_is_today() -> TestResult {
    let schedule = legacy(13)?;
    assert_eq!(
        schedule.next_occurrence_from_today(d(2026, 8, 13))?,
        Some(d(2026, 9, 13))
    );
    Ok(())
}

#[test]
fn from_today_rolls_to_next_month_when_the_expected_day_has_passed() -> TestResult {
    let schedule = legacy(5)?;
    assert_eq!(
        schedule.next_occurrence_from_today(d(2026, 8, 13))?,
        Some(d(2026, 9, 5))
    );
    Ok(())
}

#[test]
fn from_today_handles_a_day_absent_from_the_current_month_by_skipping_to_next_months_real_day()
-> TestResult {
    // Quirk: on Feb 10 a day-31 bill does not clamp to Feb 28. Date.new raises, and the rescue path
    // lands on March 31. February is skipped entirely.
    let schedule = legacy(31)?;
    assert_eq!(
        schedule.next_occurrence_from_today(d(2026, 2, 10))?,
        Some(d(2026, 3, 31))
    );
    Ok(())
}

// --- RecurringTransaction.calculate_next_expected_date_for ---
// Sure's class method is the legacy shim applied to a from-date.

#[test]
fn for_clamps_to_end_of_month_when_the_day_does_not_exist() -> TestResult {
    let schedule = legacy(31)?;
    assert_eq!(
        schedule.next_occurrence_after(d(2026, 1, 31))?,
        Some(d(2026, 2, 28))
    );
    Ok(())
}

#[test]
fn for_clamps_to_feb_29_in_a_leap_year() -> TestResult {
    let schedule = legacy(31)?;
    assert_eq!(
        schedule.next_occurrence_after(d(2024, 1, 15))?,
        Some(d(2024, 2, 29))
    );
    Ok(())
}

#[test]
fn for_lands_on_the_expected_day_in_the_month_after_from_date() -> TestResult {
    let schedule = legacy(15)?;
    assert_eq!(
        schedule.next_occurrence_after(d(2026, 8, 10))?,
        Some(d(2026, 9, 15))
    );
    Ok(())
}

// --- RecurringTransaction#calculate_next_expected_date ---

#[test]
fn instance_next_date_always_jumps_to_the_month_after_the_last_occurrence() -> TestResult {
    // Quirk (the early-payer bug): rent due on the 29th, last paid Aug 6, reads as due Sep 29. The
    // Aug 29 occurrence still ahead is skipped. Kept as-is.
    let schedule = legacy(29)?;
    assert_eq!(
        schedule.next_occurrence_after(d(2026, 8, 6))?,
        Some(d(2026, 9, 29))
    );
    Ok(())
}

#[test]
fn instance_next_date_defaults_to_counting_from_last_occurrence_date() -> TestResult {
    let schedule = legacy(15)?;
    assert_eq!(
        schedule.next_occurrence_after(d(2026, 7, 15))?,
        Some(d(2026, 8, 15))
    );
    assert_eq!(
        schedule.next_occurrence_after(d(2026, 9, 20))?,
        Some(d(2026, 10, 15))
    );
    Ok(())
}

#[test]
fn instance_next_date_clamps_to_end_of_month() -> TestResult {
    let schedule = legacy(31)?;
    assert_eq!(
        schedule.next_occurrence_after(d(2026, 1, 15))?,
        Some(d(2026, 2, 28))
    );
    Ok(())
}

// --- Identifier's private copy stays behavior-identical until it delegates ---
// The Identifier's own copy is the identifier module's. These assert the same values from Schedule.

#[test]
fn identifier_next_date_matches_the_models_math() -> TestResult {
    assert_eq!(
        legacy(31)?.next_occurrence_after(d(2026, 1, 15))?,
        Some(d(2026, 2, 28))
    );
    assert_eq!(
        legacy(29)?.next_occurrence_after(d(2026, 8, 6))?,
        Some(d(2026, 9, 29))
    );
    Ok(())
}

// --- day_of_month_scope: linear window, no wraparound, no clamping ---
// Sure's tests query `matching_transactions` (DB). The Ruby-side twin, `matches_day`, is what the
// matcher's rule check reduces to, so these assert on it with the same dates.

#[test]
fn matching_window_is_circular_a_month_end_entry_matches_a_day_1_bill() -> TestResult {
    // A bill on the 1st paid a day or two early posts at the END of the prior month.
    let schedule = legacy(1)?;
    assert!(schedule.matches_day(d(2026, 7, 2))?, "in_window");
    assert!(schedule.matches_day(d(2026, 7, 30))?, "wrapped");
    assert!(!schedule.matches_day(d(2026, 7, 27))?, "outside");
    Ok(())
}

#[test]
fn matching_window_for_day_31_keeps_its_two_day_reach() -> TestResult {
    let schedule = legacy(31)?;
    assert!(schedule.matches_day(d(2026, 7, 29))?, "in_window");
    assert!(!schedule.matches_day(d(2026, 7, 28))?, "outside");
    Ok(())
}

#[test]
fn matching_window_clamps_the_expected_day_into_short_months() -> TestResult {
    // A day-31 bill in February is due on the 28th. The 27th is one day off the clamped day.
    let schedule = legacy(31)?;
    assert!(schedule.matches_day(d(2026, 2, 27))?, "clamped");
    Ok(())
}

// --- Schedule's own surface ---

#[test]
fn occurrences_between_returns_each_monthly_occurrence_in_the_range_inclusively() -> TestResult {
    let schedule = legacy(15)?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 8, 15), d(2026, 10, 20))?,
        vec![d(2026, 8, 15), d(2026, 9, 15), d(2026, 10, 15)]
    );
    Ok(())
}

#[test]
fn occurrences_between_skips_a_first_occurrence_before_the_range_start() -> TestResult {
    let schedule = legacy(5)?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 8, 20), d(2026, 9, 30))?,
        vec![d(2026, 9, 5)]
    );
    Ok(())
}

#[test]
fn occurrences_between_clamps_through_short_months_without_losing_the_day() -> TestResult {
    let schedule = legacy(31)?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 1, 1), d(2026, 4, 15))?,
        vec![d(2026, 1, 31), d(2026, 2, 28), d(2026, 3, 31)]
    );
    Ok(())
}

#[test]
fn occurrences_between_is_empty_for_an_inverted_range() -> TestResult {
    let schedule = legacy(15)?;
    assert!(
        schedule
            .occurrences_between(d(2026, 9, 1), d(2026, 8, 1))?
            .is_empty()
    );
    Ok(())
}

#[test]
fn cycle_for_brackets_a_date_between_its_surrounding_occurrences() -> TestResult {
    let schedule = legacy(29)?;
    let cycle = schedule.cycle_for(d(2026, 8, 10))?.expect("a cycle");
    assert_eq!(cycle.start, d(2026, 7, 29));
    assert_eq!(cycle.end, d(2026, 8, 29));

    let on_day = schedule.cycle_for(d(2026, 8, 29))?.expect("a cycle");
    assert_eq!(on_day.start, d(2026, 8, 29));
    assert_eq!(on_day.end, d(2026, 9, 29));
    Ok(())
}

#[test]
fn matches_day_on_a_weekly_cadence_follows_the_weekday_not_the_day_of_month() -> TestResult {
    let schedule = simple(vec![rule(Frequency::Weekly).weekday(5).build()])?;

    // Fridays across a month boundary sit on wildly different days of month.
    assert!(schedule.matches_day(d(2026, 5, 29))?);
    assert!(schedule.matches_day(d(2026, 6, 5))?);
    assert!(schedule.matches_day(d(2026, 6, 19))?);
    assert!(
        !schedule.matches_day(d(2026, 6, 18))?,
        "a Thursday is not this bill's day"
    );
    Ok(())
}

#[test]
fn matches_day_on_a_weekly_rule_without_a_weekday_falls_back_to_the_anchors_weekday() -> TestResult
{
    let schedule = build_schedule(
        vec![rule(Frequency::Weekly).interval(2).build()],
        Some(d(2026, 8, 7)),
        WeekendAdjust::None,
        EndMode::Never,
        None,
        None,
    )?;
    assert!(
        schedule.matches_day(d(2026, 8, 21))?,
        "a Friday two weeks after the anchor"
    );
    assert!(!schedule.matches_day(d(2026, 8, 13))?);
    Ok(())
}

#[test]
fn matches_day_on_a_biweekly_cadence_rejects_the_off_weeks_weekday() -> TestResult {
    let schedule = build_schedule(
        vec![rule(Frequency::Weekly).weekday(5).interval(2).build()],
        Some(d(2026, 8, 7)),
        WeekendAdjust::None,
        EndMode::Never,
        None,
        None,
    )?;
    assert!(schedule.matches_day(d(2026, 8, 7))?);
    assert!(schedule.matches_day(d(2026, 8, 21))?);
    assert!(
        !schedule.matches_day(d(2026, 8, 14))?,
        "the right weekday in the wrong week is not this bill's day"
    );
    Ok(())
}

#[test]
fn matches_day_on_an_every_n_months_cadence_rejects_the_off_months() -> TestResult {
    let schedule = build_schedule(
        vec![rule(Frequency::Monthly).day(15).interval(3).build()],
        Some(d(2026, 2, 15)),
        WeekendAdjust::None,
        EndMode::Never,
        None,
        None,
    )?;
    assert!(schedule.matches_day(d(2026, 5, 15))?);
    assert!(
        schedule.matches_day(d(2026, 5, 17))?,
        "day drift inside the tolerance still matches"
    );
    assert!(
        !schedule.matches_day(d(2026, 4, 15))?,
        "the right day of month in an off-cycle month is not this bill's day"
    );
    Ok(())
}

#[test]
fn matches_day_stops_matching_once_the_series_has_ended_on_a_date() -> TestResult {
    let schedule = build_schedule(
        vec![monthly_on(15)],
        None,
        WeekendAdjust::None,
        EndMode::OnDate,
        Some(d(2026, 8, 15)),
        None,
    )?;
    assert!(
        schedule.matches_day(d(2026, 7, 15))?,
        "history inside the window still matches"
    );
    assert!(
        schedule.matches_day(d(2026, 8, 15))?,
        "the final occurrence still matches"
    );
    assert!(
        !schedule.matches_day(d(2026, 9, 15))?,
        "a date after the series ended is not this bill's day"
    );
    Ok(())
}

#[test]
fn matches_day_stops_matching_after_the_occurrence_count_is_exhausted() -> TestResult {
    let schedule = build_schedule(
        vec![monthly_on(15)],
        Some(d(2026, 5, 15)),
        WeekendAdjust::None,
        EndMode::AfterCount,
        None,
        Some(3),
    )?;
    assert!(
        schedule.matches_day(d(2026, 5, 15))?,
        "the first occurrence of the plan matches"
    );
    assert!(
        schedule.matches_day(d(2026, 7, 15))?,
        "the third and final occurrence matches"
    );
    assert!(
        !schedule.matches_day(d(2026, 8, 15))?,
        "a fourth occurrence never exists under a three-payment plan"
    );
    Ok(())
}

#[test]
fn matches_day_follows_a_weekend_adjusted_occurrence_to_the_day_it_is_due() -> TestResult {
    // Saturdays adjusted forward land on Monday, two days off the raw weekday.
    let schedule = build_schedule(
        vec![rule(Frequency::Weekly).weekday(6).build()],
        None,
        WeekendAdjust::After,
        EndMode::Never,
        None,
        None,
    )?;
    // Aug 15 2026 is a Saturday, so the payment is due Monday Aug 17.
    assert!(
        schedule.matches_day(d(2026, 8, 17))?,
        "the Monday the bill is actually due"
    );
    assert!(
        schedule.matches_day(d(2026, 8, 15))?,
        "the raw scheduled Saturday still matches"
    );
    assert!(
        !schedule.matches_day(d(2026, 8, 18))?,
        "a Tuesday is neither scheduled nor due"
    );
    Ok(())
}

#[test]
fn matches_day_does_not_match_an_occurrence_the_weekend_skip_removed() -> TestResult {
    let schedule = build_schedule(
        vec![monthly_on(15)],
        None,
        WeekendAdjust::Skip,
        EndMode::Never,
        None,
        None,
    )?;
    // Aug 15 2026 is a Saturday, so skip drops that month's occurrence entirely.
    assert!(
        !schedule.matches_day(d(2026, 8, 15))?,
        "a skipped occurrence does not exist, so its day matches nothing"
    );
    assert!(
        schedule.matches_day(d(2026, 9, 15))?,
        "a weekday occurrence is unaffected by skip"
    );
    Ok(())
}

// --- Rules-based engine ---

#[test]
fn weekly_rule_fires_every_week_on_its_weekday() -> TestResult {
    let schedule = simple(vec![rule(Frequency::Weekly).weekday(5).build()])?;
    // Fridays in August 2026: 7, 14, 21, 28
    assert_eq!(
        schedule.occurrences_between(d(2026, 8, 1), d(2026, 8, 31))?,
        vec![
            d(2026, 8, 7),
            d(2026, 8, 14),
            d(2026, 8, 21),
            d(2026, 8, 28)
        ]
    );
    Ok(())
}

#[test]
fn weekly_rule_without_a_weekday_generates_on_the_anchors_weekday() -> TestResult {
    let schedule = build_schedule(
        vec![rule(Frequency::Weekly).build()],
        Some(d(2026, 8, 7)),
        WeekendAdjust::None,
        EndMode::Never,
        None,
        None,
    )?;
    // Fridays, inherited from the Friday anchor: the same fallback matches_day uses.
    assert_eq!(
        schedule.occurrences_between(d(2026, 8, 1), d(2026, 8, 31))?,
        vec![
            d(2026, 8, 7),
            d(2026, 8, 14),
            d(2026, 8, 21),
            d(2026, 8, 28)
        ]
    );
    Ok(())
}

#[test]
fn weekly_rule_with_neither_weekday_nor_anchor_cannot_generate_occurrences() -> TestResult {
    let schedule = simple(vec![rule(Frequency::Weekly).build()])?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 8, 1), d(2026, 8, 31)),
        Err(ScheduleError::WeeklyRuleWithoutDay)
    );
    Ok(())
}

#[test]
fn biweekly_rule_keeps_the_anchors_phase_backward_and_forward() -> TestResult {
    let schedule = build_schedule(
        vec![rule(Frequency::Weekly).weekday(5).interval(2).build()],
        Some(d(2026, 8, 7)),
        WeekendAdjust::None,
        EndMode::Never,
        None,
        None,
    )?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 7, 20), d(2026, 9, 10))?,
        vec![d(2026, 7, 24), d(2026, 8, 7), d(2026, 8, 21), d(2026, 9, 4)]
    );
    Ok(())
}

#[test]
fn semimonthly_is_two_monthly_rules() -> TestResult {
    let schedule = simple(vec![monthly_on(1), monthly_on(15)])?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 8, 1), d(2026, 9, 20))?,
        vec![d(2026, 8, 1), d(2026, 8, 15), d(2026, 9, 1), d(2026, 9, 15)]
    );
    Ok(())
}

#[test]
fn day_of_month_minus_1_means_the_last_day_of_every_month() -> TestResult {
    let schedule = simple(vec![monthly_on(-1)])?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 1, 1), d(2026, 4, 1))?,
        vec![d(2026, 1, 31), d(2026, 2, 28), d(2026, 3, 31)]
    );
    Ok(())
}

#[test]
fn nth_weekday_rule_finds_the_third_friday() -> TestResult {
    let schedule = simple(vec![rule(Frequency::Monthly).weekday(5).ordinal(3).build()])?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 8, 1), d(2026, 9, 30))?,
        vec![d(2026, 8, 21), d(2026, 9, 18)]
    );
    Ok(())
}

#[test]
fn fifth_weekday_months_are_skipped_when_the_month_has_no_fifth() -> TestResult {
    let schedule = simple(vec![rule(Frequency::Monthly).weekday(1).ordinal(5).build()])?;
    // August 2026 has five Mondays (31st); September has only four.
    assert_eq!(
        schedule.occurrences_between(d(2026, 8, 1), d(2026, 9, 30))?,
        vec![d(2026, 8, 31)]
    );
    Ok(())
}

#[test]
fn ordinal_minus_1_is_the_last_weekday_of_the_month() -> TestResult {
    let schedule = simple(vec![
        rule(Frequency::Monthly).weekday(5).ordinal(-1).build(),
    ])?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 8, 1), d(2026, 9, 30))?,
        vec![d(2026, 8, 28), d(2026, 9, 25)]
    );
    Ok(())
}

#[test]
fn quarterly_keeps_the_anchors_month_phase() -> TestResult {
    let schedule = build_schedule(
        vec![rule(Frequency::Monthly).day(15).interval(3).build()],
        Some(d(2026, 2, 15)),
        WeekendAdjust::None,
        EndMode::Never,
        None,
        None,
    )?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 1, 1), d(2026, 9, 30))?,
        vec![d(2026, 2, 15), d(2026, 5, 15), d(2026, 8, 15)]
    );
    Ok(())
}

#[test]
fn yearly_rule_clamps_feb_29_outside_leap_years() -> TestResult {
    let schedule = simple(vec![rule(Frequency::Yearly).month(2).day(29).build()])?;
    assert_eq!(
        schedule.occurrences_between(d(2024, 1, 1), d(2026, 12, 31))?,
        vec![d(2024, 2, 29), d(2025, 2, 28), d(2026, 2, 28)]
    );
    Ok(())
}

#[test]
fn weekend_adjust_before_moves_saturday_and_sunday_to_friday() -> TestResult {
    // Aug 15 2026 is a Saturday, Sep 15 a Tuesday.
    let schedule = build_schedule(
        vec![monthly_on(15)],
        None,
        WeekendAdjust::Before,
        EndMode::Never,
        None,
        None,
    )?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 8, 1), d(2026, 9, 30))?,
        vec![d(2026, 8, 14), d(2026, 9, 15)]
    );
    Ok(())
}

#[test]
fn weekend_adjust_after_moves_to_monday_and_skip_drops_the_occurrence() -> TestResult {
    let after = build_schedule(
        vec![monthly_on(15)],
        None,
        WeekendAdjust::After,
        EndMode::Never,
        None,
        None,
    )?;
    assert_eq!(
        after.occurrences_between(d(2026, 8, 1), d(2026, 9, 30))?,
        vec![d(2026, 8, 17), d(2026, 9, 15)]
    );

    let skip = build_schedule(
        vec![monthly_on(15)],
        None,
        WeekendAdjust::Skip,
        EndMode::Never,
        None,
        None,
    )?;
    assert_eq!(
        skip.occurrences_between(d(2026, 8, 1), d(2026, 9, 30))?,
        vec![d(2026, 9, 15)]
    );
    Ok(())
}

#[test]
fn weekend_adjustment_near_the_window_edge_cannot_lose_an_occurrence() -> TestResult {
    // Due Sat Aug 1 2026, adjusted back to Fri Jul 31: a July-only query finds it, an August-only
    // query does not.
    let schedule = build_schedule(
        vec![monthly_on(1)],
        None,
        WeekendAdjust::Before,
        EndMode::Never,
        None,
        None,
    )?;
    assert!(
        schedule
            .occurrences_between(d(2026, 7, 1), d(2026, 7, 31))?
            .contains(&d(2026, 7, 31))
    );
    assert!(
        !schedule
            .occurrences_between(d(2026, 8, 1), d(2026, 8, 31))?
            .contains(&d(2026, 7, 31))
    );
    Ok(())
}

#[test]
fn end_on_truncates_the_series() -> TestResult {
    let schedule = build_schedule(
        vec![monthly_on(15)],
        None,
        WeekendAdjust::None,
        EndMode::OnDate,
        Some(d(2026, 9, 30)),
        None,
    )?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 8, 1), d(2026, 12, 31))?,
        vec![d(2026, 8, 15), d(2026, 9, 15)]
    );
    assert_eq!(schedule.first_occurrence_after(d(2026, 9, 15))?, None);
    Ok(())
}

#[test]
fn after_count_caps_lifetime_occurrences_from_the_anchor() -> TestResult {
    let schedule = build_schedule(
        vec![monthly_on(15)],
        Some(d(2026, 8, 15)),
        WeekendAdjust::None,
        EndMode::AfterCount,
        None,
        Some(3),
    )?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 1, 1), d(2027, 12, 31))?,
        vec![d(2026, 8, 15), d(2026, 9, 15), d(2026, 10, 15)]
    );
    assert_eq!(
        schedule.first_occurrence_after(d(2026, 9, 15))?,
        Some(d(2026, 10, 15))
    );
    assert_eq!(schedule.first_occurrence_after(d(2026, 10, 15))?, None);
    Ok(())
}

#[test]
fn a_future_anchored_after_count_plan_stays_out_of_windows_that_end_before_it() -> TestResult {
    let schedule = build_schedule(
        vec![monthly_on(15)],
        Some(d(2026, 10, 15)),
        WeekendAdjust::None,
        EndMode::AfterCount,
        None,
        Some(3),
    )?;
    assert!(
        schedule
            .occurrences_between(d(2026, 8, 1), d(2026, 9, 30))?
            .is_empty(),
        "the anchor occurrence is beyond the window and must not leak into it"
    );
    assert_eq!(
        schedule.occurrences_between(d(2026, 8, 1), d(2026, 10, 31))?,
        vec![d(2026, 10, 15)]
    );
    Ok(())
}

#[test]
fn after_count_counts_an_anchor_occurrence_adjusted_before_the_anchor_date() -> TestResult {
    // Aug 15 2026 is a Saturday, so "before" moves the first payment to Friday Aug 14, a day before
    // the anchor. It is still the plan's first occurrence; a three-payment plan must not materialize
    // a November one.
    let schedule = build_schedule(
        vec![monthly_on(15)],
        Some(d(2026, 8, 15)),
        WeekendAdjust::Before,
        EndMode::AfterCount,
        None,
        Some(3),
    )?;
    assert_eq!(
        schedule.occurrences_between(d(2026, 1, 1), d(2027, 12, 31))?,
        vec![d(2026, 8, 14), d(2026, 9, 15), d(2026, 10, 15)]
    );
    assert_eq!(
        schedule.first_occurrence_after(d(2026, 10, 15))?,
        None,
        "a fourth occurrence never exists under a three-payment plan"
    );
    Ok(())
}

#[test]
fn first_occurrence_after_survives_long_weekend_skip_droughts() -> TestResult {
    // A yearly bill due on a Saturday with skip adjustment has no occurrence that year at all. The
    // search must roll to the next non-weekend year.
    let schedule = build_schedule(
        vec![rule(Frequency::Yearly).month(8).day(15).build()],
        None,
        WeekendAdjust::Skip,
        EndMode::Never,
        None,
        None,
    )?;
    // Aug 15: 2026 Saturday (skipped), 2027 Sunday (skipped), 2028 Tuesday.
    assert_eq!(
        schedule.first_occurrence_after(d(2026, 1, 1))?,
        Some(d(2028, 8, 15))
    );
    Ok(())
}

#[test]
fn occurrences_per_year_sums_rule_cadences() -> TestResult {
    let semimonthly = simple(vec![monthly_on(1), monthly_on(15)])?;
    assert!((semimonthly.occurrences_per_year() - 24.0).abs() < 0.001);

    let biweekly = build_schedule(
        vec![rule(Frequency::Weekly).weekday(5).interval(2).build()],
        Some(d(2026, 8, 7)),
        WeekendAdjust::None,
        EndMode::Never,
        None,
        None,
    )?;
    assert!((biweekly.occurrences_per_year() - 26.09).abs() < 0.01);
    Ok(())
}

#[test]
fn legacy_shims_fall_through_to_correct_semantics_for_non_monthly_shapes() -> TestResult {
    let schedule = simple(vec![rule(Frequency::Weekly).weekday(5).build()])?;
    // Aug 13 2026 is a Thursday; the next Friday is the 14th.
    assert_eq!(
        schedule.next_occurrence_after(d(2026, 8, 13))?,
        Some(d(2026, 8, 14))
    );
    Ok(())
}

#[test]
fn interval_rules_refuse_to_build_without_an_anchor() {
    let built = simple(vec![rule(Frequency::Weekly).weekday(5).interval(2).build()]);
    assert_eq!(built.err(), Some(ScheduleError::AnchorRequiredForInterval));
}

#[test]
fn cycle_for_works_across_rule_shapes() -> TestResult {
    let schedule = simple(vec![monthly_on(1), monthly_on(15)])?;
    let cycle = schedule.cycle_for(d(2026, 8, 10))?.expect("a cycle");
    assert_eq!(cycle.start, d(2026, 8, 1));
    assert_eq!(cycle.end, d(2026, 8, 15));
    Ok(())
}

// The legacy shim builds Date.new from expected_day_of_month, and a nil there raises TypeError past
// the ArgumentError rescue.
#[test]
fn a_rules_backed_schedule_with_no_legacy_day_never_enters_the_shim() -> TestResult {
    let schedule = simple(vec![monthly_on(12)])?;
    let next = schedule
        .next_occurrence_from_today(d(2026, 8, 13))?
        .expect("an occurrence");
    assert_eq!(next.day(), 12);
    Ok(())
}
