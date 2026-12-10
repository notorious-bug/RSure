//! Sure's `RecurrenceRule`: one repetition pattern of a recurring transaction, and the validations
//! the model runs on save.
//!
//! A series usually has one rule ("monthly on the 15th"). Patterns that fire more than once per
//! period are several rules ("semimonthly" is two monthly rules). A series with no rules means
//! "monthly on its expected day"; `Schedule` synthesizes that implicit rule.
//!
//! Day anchoring is exactly one of a day of month (1..=31, or [`LAST`]) or a
//! `(weekday, weekday_ordinal)` pair ("3rd Friday"; ordinal [`LAST`] is the last one).

use chrono::NaiveDateTime;
use kernel::models::{Frequency, RecurrenceRule as Row};
use uuid::Uuid;

/// Sure's `RecurrenceRule::LAST`: the last day of the month, or the last weekday of it.
pub const LAST: i32 = -1;

/// A rule as the schedule and the picker see it. `weekday` counts from Sunday = 0, as Ruby's `wday`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecurrenceRule {
    pub frequency: Frequency,
    pub interval: i32,
    pub day_of_month: Option<i32>,
    pub weekday: Option<i32>,
    pub weekday_ordinal: Option<i32>,
    pub month_of_year: Option<i32>,
    pub position: i32,
}

/// A failed validation, one per check of Sure's model (the messages live in the forms).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RuleError {
    #[error("interval must be greater than 0")]
    IntervalNotPositive,
    #[error("day of month must be between -1 and 31, other than 0")]
    DayOfMonthOutOfRange,
    #[error("weekday must be between 0 and 6")]
    WeekdayOutOfRange,
    #[error("weekday ordinal must be between -1 and 5, other than 0")]
    WeekdayOrdinalOutOfRange,
    #[error("month of year must be between 1 and 12")]
    MonthOutOfRange,
    #[error("position must be 0 or greater")]
    PositionNegative,
    #[error("weekday is required for a weekly rule")]
    WeekdayRequiredForWeekly,
    #[error("week of month is not allowed for a weekly rule")]
    OrdinalNotAllowedForWeekly,
    #[error("day of month is not allowed for a weekly rule")]
    DayOfMonthNotAllowedForWeekly,
    #[error("month is not allowed for this frequency")]
    MonthNotAllowed,
    #[error("month is required for a yearly rule")]
    MonthRequiredForYearly,
    #[error("a rule needs either a day of month or a weekday")]
    DaySpecRequired,
    #[error("week of month is required with a weekday")]
    OrdinalRequiredWithWeekday,
    #[error("week of month is not allowed without a weekday")]
    OrdinalNotAllowedWithoutWeekday,
}

impl RecurrenceRule {
    /// Sure's validations, in the order the model reports them. An empty list means valid.
    pub fn validate(&self) -> Vec<RuleError> {
        let mut errors = Vec::new();

        if self.interval < 1 {
            errors.push(RuleError::IntervalNotPositive);
        }
        if self
            .day_of_month
            .is_some_and(|day| !(-1..=31).contains(&day) || day == 0)
        {
            errors.push(RuleError::DayOfMonthOutOfRange);
        }
        if self
            .weekday
            .is_some_and(|weekday| !(0..=6).contains(&weekday))
        {
            errors.push(RuleError::WeekdayOutOfRange);
        }
        if self
            .weekday_ordinal
            .is_some_and(|ordinal| !(-1..=5).contains(&ordinal) || ordinal == 0)
        {
            errors.push(RuleError::WeekdayOrdinalOutOfRange);
        }
        if self
            .month_of_year
            .is_some_and(|month| !(1..=12).contains(&month))
        {
            errors.push(RuleError::MonthOutOfRange);
        }
        if self.position < 0 {
            errors.push(RuleError::PositionNegative);
        }

        self.day_spec_errors(&mut errors);
        errors
    }

    fn day_spec_errors(&self, errors: &mut Vec<RuleError>) {
        match self.frequency {
            Frequency::Weekly => {
                if self.weekday.is_none() {
                    errors.push(RuleError::WeekdayRequiredForWeekly);
                }
                if self.weekday_ordinal.is_some() {
                    errors.push(RuleError::OrdinalNotAllowedForWeekly);
                }
                if self.day_of_month.is_some() {
                    errors.push(RuleError::DayOfMonthNotAllowedForWeekly);
                }
                if self.month_of_year.is_some() {
                    errors.push(RuleError::MonthNotAllowed);
                }
            }
            Frequency::Monthly | Frequency::Yearly => {
                if self.frequency == Frequency::Yearly {
                    if self.month_of_year.is_none() {
                        errors.push(RuleError::MonthRequiredForYearly);
                    }
                } else if self.month_of_year.is_some() {
                    errors.push(RuleError::MonthNotAllowed);
                }

                if self.day_of_month.is_some() == self.weekday.is_some() {
                    errors.push(RuleError::DaySpecRequired);
                }
                if self.weekday.is_some() && self.weekday_ordinal.is_none() {
                    errors.push(RuleError::OrdinalRequiredWithWeekday);
                }
                if self.weekday_ordinal.is_some() && self.weekday.is_none() {
                    errors.push(RuleError::OrdinalNotAllowedWithoutWeekday);
                }
            }
        }
    }

    /// Reads a stored row. Callers sort the rows by `position` before building a series.
    pub fn from_row(row: &Row) -> Self {
        Self {
            frequency: row.frequency,
            interval: row.interval,
            day_of_month: row.day_of_month,
            weekday: row.weekday,
            weekday_ordinal: row.weekday_ordinal,
            month_of_year: row.month_of_year,
            position: row.position,
        }
    }

    /// The row to insert or write for this rule. `at` fills both timestamps.
    pub fn to_row(&self, id: Uuid, recurring_transaction_id: Uuid, at: NaiveDateTime) -> Row {
        Row {
            id,
            created_at: at,
            day_of_month: self.day_of_month,
            frequency: self.frequency,
            interval: self.interval,
            month_of_year: self.month_of_year,
            position: self.position,
            recurring_transaction_id,
            updated_at: at,
            weekday: self.weekday,
            weekday_ordinal: self.weekday_ordinal,
        }
    }
}
