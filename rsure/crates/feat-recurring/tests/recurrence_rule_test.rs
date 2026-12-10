//! Checks for the validations of Sure's `RecurrenceRule` model (`app/models/recurrence_rule.rb`).
//! Sure has no test file of its own for these, so the expectations follow the model's validations.

mod common;

use feat_recurring::engine::recurrence_rule::{LAST, RecurrenceRule, RuleError};
use kernel::models::Frequency;

fn rule(frequency: Frequency) -> RecurrenceRule {
    RecurrenceRule {
        frequency,
        interval: 1,
        day_of_month: None,
        weekday: None,
        weekday_ordinal: None,
        month_of_year: None,
        position: 0,
    }
}

#[test]
fn a_monthly_day_of_month_rule_is_valid() {
    let monthly = RecurrenceRule {
        day_of_month: Some(15),
        ..rule(Frequency::Monthly)
    };
    assert!(monthly.validate().is_empty());
}

#[test]
fn last_day_of_month_is_a_valid_day_of_month() {
    let last = RecurrenceRule {
        day_of_month: Some(LAST),
        ..rule(Frequency::Monthly)
    };
    assert!(last.validate().is_empty());
}

#[test]
fn a_day_of_month_of_zero_is_refused() {
    let zero = RecurrenceRule {
        day_of_month: Some(0),
        ..rule(Frequency::Monthly)
    };
    assert_eq!(zero.validate(), vec![RuleError::DayOfMonthOutOfRange]);
}

#[test]
fn a_weekly_rule_needs_a_weekday_and_no_day_of_month() {
    assert_eq!(
        rule(Frequency::Weekly).validate(),
        vec![RuleError::WeekdayRequiredForWeekly]
    );

    let with_day = RecurrenceRule {
        weekday: Some(5),
        day_of_month: Some(3),
        ..rule(Frequency::Weekly)
    };
    assert_eq!(
        with_day.validate(),
        vec![RuleError::DayOfMonthNotAllowedForWeekly]
    );
}

#[test]
fn a_monthly_rule_needs_exactly_one_day_spec() {
    assert_eq!(
        rule(Frequency::Monthly).validate(),
        vec![RuleError::DaySpecRequired]
    );

    let both = RecurrenceRule {
        day_of_month: Some(1),
        weekday: Some(5),
        weekday_ordinal: Some(1),
        ..rule(Frequency::Monthly)
    };
    assert_eq!(both.validate(), vec![RuleError::DaySpecRequired]);
}

#[test]
fn a_nth_weekday_rule_needs_its_ordinal() {
    let no_ordinal = RecurrenceRule {
        weekday: Some(5),
        ..rule(Frequency::Monthly)
    };
    assert_eq!(
        no_ordinal.validate(),
        vec![RuleError::OrdinalRequiredWithWeekday]
    );

    let third_friday = RecurrenceRule {
        weekday: Some(5),
        weekday_ordinal: Some(3),
        ..rule(Frequency::Monthly)
    };
    assert!(third_friday.validate().is_empty());
}

#[test]
fn a_yearly_rule_needs_a_month() {
    let no_month = RecurrenceRule {
        day_of_month: Some(1),
        ..rule(Frequency::Yearly)
    };
    assert_eq!(no_month.validate(), vec![RuleError::MonthRequiredForYearly]);

    let with_month = RecurrenceRule {
        day_of_month: Some(1),
        month_of_year: Some(12),
        ..rule(Frequency::Yearly)
    };
    assert!(with_month.validate().is_empty());
}

#[test]
fn interval_position_and_month_ranges_are_checked() {
    let zero_interval = RecurrenceRule {
        interval: 0,
        day_of_month: Some(1),
        ..rule(Frequency::Monthly)
    };
    assert_eq!(
        zero_interval.validate(),
        vec![RuleError::IntervalNotPositive]
    );

    let bad_month = RecurrenceRule {
        day_of_month: Some(1),
        month_of_year: Some(13),
        ..rule(Frequency::Yearly)
    };
    assert_eq!(bad_month.validate(), vec![RuleError::MonthOutOfRange]);

    let negative_position = RecurrenceRule {
        position: -1,
        day_of_month: Some(1),
        ..rule(Frequency::Monthly)
    };
    assert_eq!(
        negative_position.validate(),
        vec![RuleError::PositionNegative]
    );
}
