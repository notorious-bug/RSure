//! Sure's `RecurringTransaction::Schedule`: all date math for a series, driven by its rules.
//!
//! Pure: no database and no clock. Where Sure reads `Date.current`, the caller passes `today`.
//!
//! Two families of methods coexist, as in Sure:
//! - `occurrences_between`, `first_occurrence_after`, `cycle_for`: the rules-based engine.
//! - `next_occurrence_after`, `next_occurrence_from_today`: legacy shims that keep the
//!   `next_expected_date` math identical for series of the one shape the old code could express,
//!   and fall through to the engine for every other shape.

use std::collections::BTreeSet;
use std::ops::Range;

use chrono::{Datelike, Duration, Months, NaiveDate, Weekday};
use kernel::models::{
    EndMode, Frequency, RecurrenceRule as Row, RecurringTransaction, WeekendAdjust,
};
use thiserror::Error;

use super::recurrence_rule::{LAST, RecurrenceRule};

/// How far an entry's day-of-month may drift from the expected day and still count as the same
/// occurrence.
pub const DAY_MATCH_TOLERANCE: i64 = 2;

/// Weekend-adjusted occurrences move at most 2 days; raw generation pads its range by this much,
/// so adjusted dates cannot escape a query window.
pub const WEEKEND_MARGIN: i64 = 3;

/// `first_occurrence_after` gives up after this many days. Weekend skips can drop consecutive
/// occurrences, so the search loops, but boundedly.
pub const SEARCH_CAP_DAYS: i64 = 366 * 10;

/// Padding added to the longest gap between occurrences when sizing search windows.
const SEARCH_PAD_DAYS: i64 = 40;

/// One generated occurrence: the raw schedule date (its permanent identity) and the
/// weekend-adjusted date it is actually due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair {
    pub original_due_on: NaiveDate,
    pub due_on: NaiveDate,
}

/// Everything a [`Schedule`] is built from. `rules` may be empty: the schedule then runs
/// monthly on `expected_day_of_month`.
#[derive(Debug, Clone)]
pub struct ScheduleSpec {
    pub expected_day_of_month: Option<i32>,
    pub rules: Vec<RecurrenceRule>,
    pub anchor_date: Option<NaiveDate>,
    pub weekend_adjust: WeekendAdjust,
    pub end_mode: EndMode,
    pub end_on: Option<NaiveDate>,
    pub end_after_count: Option<i32>,
}

/// Sure's `ArgumentError`s, plus the rule shapes that would crash Sure's generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ScheduleError {
    #[error("an anchor_date is required when a rule repeats every 2 or more periods")]
    AnchorRequiredForInterval,
    #[error("an anchor_date is required to count occurrences from")]
    AnchorRequiredForCount,
    #[error("a schedule needs rules or an expected_day_of_month")]
    NoRulesOrExpectedDay,
    #[error("a weekly rule needs a weekday or an anchor_date")]
    WeeklyRuleWithoutDay,
    #[error(
        "a rule needs an interval of at least 1, a day or weekday, and a month for yearly rules"
    )]
    InvalidRule,
}

#[derive(Debug, Clone)]
pub struct Schedule {
    expected_day_of_month: Option<i32>,
    rules: Vec<RecurrenceRule>,
    anchor_date: Option<NaiveDate>,
    weekend_adjust: WeekendAdjust,
    end_mode: EndMode,
    end_on: Option<NaiveDate>,
    end_after_count: Option<i32>,
}

impl Schedule {
    pub fn new(spec: ScheduleSpec) -> Result<Self, ScheduleError> {
        let rules = if spec.rules.is_empty() {
            let day = spec
                .expected_day_of_month
                .ok_or(ScheduleError::NoRulesOrExpectedDay)?;
            vec![RecurrenceRule {
                frequency: Frequency::Monthly,
                interval: 1,
                day_of_month: Some(day),
                weekday: None,
                weekday_ordinal: None,
                month_of_year: None,
                position: 0,
            }]
        } else {
            spec.rules
        };

        if rules.iter().any(|rule| rule.interval > 1) && spec.anchor_date.is_none() {
            return Err(ScheduleError::AnchorRequiredForInterval);
        }
        if spec.end_mode == EndMode::AfterCount && spec.anchor_date.is_none() {
            return Err(ScheduleError::AnchorRequiredForCount);
        }
        if rules.iter().any(is_invalid_shape) {
            return Err(ScheduleError::InvalidRule);
        }

        Ok(Self {
            expected_day_of_month: spec.expected_day_of_month,
            rules,
            anchor_date: spec.anchor_date,
            weekend_adjust: spec.weekend_adjust,
            end_mode: spec.end_mode,
            end_on: spec.end_on,
            end_after_count: spec.end_after_count,
        })
    }

    /// The schedule of a stored series and its rules (sorted by `position`).
    pub fn from_row(row: &RecurringTransaction, rules: &[Row]) -> Result<Self, ScheduleError> {
        Self::new(ScheduleSpec {
            expected_day_of_month: Some(row.expected_day_of_month),
            rules: rules.iter().map(RecurrenceRule::from_row).collect(),
            anchor_date: row.anchor_date.or(Some(row.last_occurrence_date)),
            weekend_adjust: row.weekend_adjust,
            end_mode: row.end_mode,
            end_on: row.end_on,
            end_after_count: row.end_after_count,
        })
    }

    pub fn rules(&self) -> &[RecurrenceRule] {
        &self.rules
    }

    pub fn anchor_date(&self) -> Option<NaiveDate> {
        self.anchor_date
    }

    pub fn expected_day_of_month(&self) -> Option<i32> {
        self.expected_day_of_month
    }

    /// Distance between two days on the 31-day calendar circle, so the 30th and the 1st are two
    /// days apart, not twenty-nine.
    pub fn circular_day_distance(day1: i64, day2: i64) -> i64 {
        let linear = (day1 - day2).abs();
        linear.min(31 - linear)
    }

    /// SQL selecting entries whose day-of-month lies within the tolerance of the expected day on
    /// the circular calendar, with the expected day clamped into short months. The two arguments
    /// are the bind placeholders (Sure's `:expected_day` and `:tolerance`), e.g. `$1` and `$2`.
    pub fn day_window_sql(expected_day_param: &str, tolerance_param: &str) -> String {
        let clamped = format!(
            "LEAST({expected_day_param}, EXTRACT(DAY FROM (DATE_TRUNC('month', entries.date) + INTERVAL '1 month' - INTERVAL '1 day')))"
        );
        let distance = format!("ABS(EXTRACT(DAY FROM entries.date) - {clamped})");
        format!("LEAST({distance}, 31 - {distance}) <= {tolerance_param}")
    }

    /// Ruby-side twin of [`Schedule::day_window_sql`]: whether one of the rules' occurrences is
    /// within reach of `date`. End conditions and weekend adjustment apply as in generation, and
    /// a weekly cadence matches its exact weekday.
    pub fn matches_day(&self, date: NaiveDate) -> Result<bool, ScheduleError> {
        for rule in &self.rules {
            if self.rule_matches_day(rule, date)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Every occurrence whose due date falls in the range, as (original, due) pairs. Occurrence
    /// rows key on the original, so identity survives weekend adjustment.
    pub fn occurrence_pairs_between(
        &self,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<Vec<Pair>, ScheduleError> {
        if start > end {
            return Ok(Vec::new());
        }
        if self.end_mode == EndMode::AfterCount {
            // Both bounds: lifetime_pairs computes through the anchor even when the anchor sits
            // past `end`, so a future-anchored plan would otherwise leak into the window.
            Ok(self
                .lifetime_pairs(end)?
                .into_iter()
                .filter(|pair| pair.due_on >= start && pair.due_on <= end)
                .collect())
        } else {
            self.adjusted_pairs(start, end)
        }
    }

    /// Every due date in the range, weekend-adjusted, end-truncated, sorted and deduplicated.
    pub fn occurrences_between(
        &self,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<Vec<NaiveDate>, ScheduleError> {
        let due: BTreeSet<NaiveDate> = self
            .occurrence_pairs_between(start, end)?
            .into_iter()
            .map(|pair| pair.due_on)
            .collect();
        Ok(due.into_iter().collect())
    }

    /// The first occurrence strictly after `date`, or `None` once the series has ended.
    pub fn first_occurrence_after(
        &self,
        date: NaiveDate,
    ) -> Result<Option<NaiveDate>, ScheduleError> {
        let window = self.longest_period_days();
        let cap = date + Duration::days(SEARCH_CAP_DAYS);
        let mut cursor = date + Duration::days(1);

        while cursor <= cap {
            let window_end = cursor + Duration::days(window);
            if let Some(found) = self.occurrences_between(cursor, window_end)?.first() {
                return Ok(Some(*found));
            }
            if self.ended_before(window_end)? {
                return Ok(None);
            }
            cursor = window_end + Duration::days(1);
        }
        Ok(None)
    }

    /// The period containing `date`: from the last occurrence on or before it (inclusive) up to the
    /// next one (exclusive). A monthly bill's cycle is its billing month.
    pub fn cycle_for(&self, date: NaiveDate) -> Result<Option<Range<NaiveDate>>, ScheduleError> {
        let window = self.longest_period_days();
        let lookback_start = date - Duration::days(window * 2);
        let lookback = self.occurrences_between(lookback_start, date)?;

        let cycle_start = match lookback.last() {
            Some(last) => *last,
            None => match self.first_occurrence_after(lookback_start - Duration::days(1))? {
                Some(first) => first,
                None => return Ok(None),
            },
        };
        Ok(self
            .first_occurrence_after(cycle_start)?
            .map(|cycle_end| cycle_start..cycle_end))
    }

    /// Average occurrences per year across all rules. The model turns this into a
    /// monthly-equivalent amount.
    pub fn occurrences_per_year(&self) -> f64 {
        self.rules
            .iter()
            .map(|rule| match rule.frequency {
                Frequency::Weekly => 365.25 / (7.0 * f64::from(rule.interval)),
                Frequency::Monthly => 12.0 / f64::from(rule.interval),
                Frequency::Yearly => 1.0 / f64::from(rule.interval),
            })
            .sum()
    }

    /// Legacy shim: the occurrence after `date`.
    pub fn next_occurrence_after(
        &self,
        date: NaiveDate,
    ) -> Result<Option<NaiveDate>, ScheduleError> {
        match self.legacy_day() {
            Some(day) => Ok(Some(occurrence_in_month(next_month(date), day))),
            None => self.first_occurrence_after(date),
        }
    }

    /// Legacy shim: the next occurrence counting from `today`, this month first.
    pub fn next_occurrence_from_today(
        &self,
        today: NaiveDate,
    ) -> Result<Option<NaiveDate>, ScheduleError> {
        let Some(day) = self.legacy_day() else {
            return self.first_occurrence_after(today);
        };

        // Preserved quirk: no clamping here. A day-31 bill skips February entirely and lands on
        // March 31.
        let this_month = ymd(today.year(), today.month() as i32, day).filter(|date| *date > today);
        if let Some(this_month) = this_month {
            return Ok(Some(this_month));
        }
        Ok(Some(occurrence_in_month(next_month(today), day)))
    }

    fn rule_matches_day(
        &self,
        rule: &RecurrenceRule,
        date: NaiveDate,
    ) -> Result<bool, ScheduleError> {
        if rule.frequency == Frequency::Weekly {
            // A weekly rule without a weekday inherits the anchor's. With neither there is
            // nothing to reject on, so any day matches.
            let Some(weekday) = rule.weekday.or_else(|| self.anchor_date.map(wday)) else {
                return Ok(true);
            };
            let exact = RecurrenceRule {
                weekday: Some(weekday),
                ..*rule
            };
            self.rule_occurrence_near(&exact, date, 0)
        } else {
            self.rule_occurrence_near(rule, date, DAY_MATCH_TOLERANCE)
        }
    }

    /// True when one of the rule's occurrences is observable within `tolerance` days of `date`:
    /// on its raw day, or on its weekend-adjusted due day.
    fn rule_occurrence_near(
        &self,
        rule: &RecurrenceRule,
        date: NaiveDate,
        tolerance: i64,
    ) -> Result<bool, ScheduleError> {
        let window = tolerance + WEEKEND_MARGIN;
        for original in self.raw_occurrences(
            rule,
            date - Duration::days(window),
            date + Duration::days(window),
        )? {
            let Some(due) = self.adjust_for_weekend(original) else {
                continue;
            };
            if self.past_end_date(due) || self.beyond_occurrence_count(original)? {
                continue;
            }
            if (original - date).num_days().abs() <= tolerance
                || (due - date).num_days().abs() <= tolerance
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Under an after-count end, an occurrence exists only while it is one of the series' first
    /// `end_after_count` occurrences, counted from the anchor.
    fn beyond_occurrence_count(&self, original: NaiveDate) -> Result<bool, ScheduleError> {
        if self.end_mode != EndMode::AfterCount {
            return Ok(false);
        }
        let through = original + Duration::days(WEEKEND_MARGIN);
        Ok(!self
            .lifetime_pairs(through)?
            .iter()
            .any(|pair| pair.original_due_on == original))
    }

    fn adjusted_pairs(&self, start: NaiveDate, end: NaiveDate) -> Result<Vec<Pair>, ScheduleError> {
        let margin = Duration::days(WEEKEND_MARGIN);
        let mut raw = BTreeSet::new();
        for rule in &self.rules {
            raw.extend(self.raw_occurrences(rule, start - margin, end + margin)?);
        }

        let mut pairs = Vec::new();
        for original in raw {
            let Some(due) = self.adjust_for_weekend(original) else {
                continue;
            };
            if due >= start && due <= end && !self.past_end_date(due) {
                pairs.push(Pair {
                    original_due_on: original,
                    due_on: due,
                });
            }
        }
        Ok(pairs)
    }

    /// The series' first `end_after_count` occurrences, counted from the anchor, up to `through`.
    /// Membership keys on the raw date: the lookup starts before the anchor, so an anchor
    /// occurrence moved earlier by weekend adjustment still counts as the first one.
    fn lifetime_pairs(&self, through: NaiveDate) -> Result<Vec<Pair>, ScheduleError> {
        let Some(anchor) = self.anchor_date else {
            return Ok(Vec::new());
        };
        let count = usize::try_from(self.end_after_count.unwrap_or(0)).unwrap_or(0);
        let upper = through.max(anchor);
        Ok(self
            .adjusted_pairs(anchor - Duration::days(WEEKEND_MARGIN), upper)?
            .into_iter()
            .filter(|pair| pair.original_due_on >= anchor)
            .take(count)
            .collect())
    }

    fn ended_before(&self, date: NaiveDate) -> Result<bool, ScheduleError> {
        match self.end_mode {
            EndMode::OnDate => Ok(self.end_on.is_some_and(|end_on| end_on < date)),
            EndMode::AfterCount => {
                let count = usize::try_from(self.end_after_count.unwrap_or(0)).unwrap_or(0);
                Ok(self.lifetime_pairs(date)?.len() >= count)
            }
            EndMode::Never => Ok(false),
        }
    }

    fn past_end_date(&self, date: NaiveDate) -> bool {
        self.end_mode == EndMode::OnDate && self.end_on.is_some_and(|end_on| date > end_on)
    }

    fn adjust_for_weekend(&self, date: NaiveDate) -> Option<NaiveDate> {
        let weekday = date.weekday();
        if weekday != Weekday::Sat && weekday != Weekday::Sun {
            return Some(date);
        }
        let saturday = weekday == Weekday::Sat;
        match self.weekend_adjust {
            WeekendAdjust::Skip => None,
            WeekendAdjust::Before => Some(date - Duration::days(if saturday { 1 } else { 2 })),
            WeekendAdjust::After => Some(date + Duration::days(if saturday { 2 } else { 1 })),
            WeekendAdjust::None => Some(date),
        }
    }

    fn raw_occurrences(
        &self,
        rule: &RecurrenceRule,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<Vec<NaiveDate>, ScheduleError> {
        match rule.frequency {
            Frequency::Weekly => self.weekly_occurrences(rule, start, end),
            Frequency::Monthly => Ok(self.monthly_occurrences(rule, start, end)),
            Frequency::Yearly => Ok(self.yearly_occurrences(rule, start, end)),
        }
    }

    /// The anchor fixes which week an every-N cadence fires in. Occurrences extend backward as
    /// well as forward, so history can be reconstructed.
    fn weekly_occurrences(
        &self,
        rule: &RecurrenceRule,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<Vec<NaiveDate>, ScheduleError> {
        let weekday = rule
            .weekday
            .or_else(|| self.anchor_date.map(wday))
            .ok_or(ScheduleError::WeeklyRuleWithoutDay)?;
        let step = 7 * i64::from(rule.interval);
        let reference = self.anchor_date.unwrap_or(start);
        let base = reference + Duration::days(i64::from((weekday - wday(reference)).rem_euclid(7)));

        let first_step = ceil_div((start - base).num_days(), step);
        let mut cursor = base + Duration::days(first_step * step);
        let mut occurrences = Vec::new();
        while cursor <= end {
            occurrences.push(cursor);
            cursor += Duration::days(step);
        }
        Ok(occurrences)
    }

    fn monthly_occurrences(
        &self,
        rule: &RecurrenceRule,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Vec<NaiveDate> {
        let reference_month = month_index(self.anchor_date.unwrap_or(start));
        let interval = i64::from(rule.interval);
        let Some(mut month) = ymd(start.year(), start.month() as i32, 1) else {
            return Vec::new();
        };

        let mut occurrences = Vec::new();
        while month <= end {
            if (month_index(month) - reference_month).rem_euclid(interval) == 0 {
                occurrences.extend(
                    self.date_in_month(rule, month)
                        .filter(|date| (start..=end).contains(date)),
                );
            }
            month = next_month(month);
        }
        occurrences
    }

    fn yearly_occurrences(
        &self,
        rule: &RecurrenceRule,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Vec<NaiveDate> {
        let reference_year = self.anchor_date.unwrap_or(start).year();
        let interval = i64::from(rule.interval);
        let Some(month) = rule.month_of_year else {
            return Vec::new();
        };

        let mut occurrences = Vec::new();
        for year in start.year()..=end.year() {
            if (i64::from(year) - i64::from(reference_year)).rem_euclid(interval) != 0 {
                continue;
            }
            let Some(month_start) = ymd(year, month, 1) else {
                continue;
            };
            occurrences.extend(
                self.date_in_month(rule, month_start)
                    .filter(|date| (start..=end).contains(date)),
            );
        }
        occurrences
    }

    /// The rule's day within the month: a day of month (clamped into short months, [`LAST`]
    /// meaning the last day) or an nth weekday (`None` when the month has no such fifth weekday).
    fn date_in_month(&self, rule: &RecurrenceRule, month_start: NaiveDate) -> Option<NaiveDate> {
        match rule.day_of_month {
            Some(LAST) => Some(end_of_month(month_start)),
            Some(day) => Some(
                ymd(month_start.year(), month_start.month() as i32, day)
                    .unwrap_or_else(|| end_of_month(month_start)),
            ),
            None => nth_weekday_in_month(month_start, rule.weekday?, rule.weekday_ordinal?),
        }
    }

    /// The longest gap between consecutive occurrences of any rule, padded. Sizes search windows.
    fn longest_period_days(&self) -> i64 {
        self.rules
            .iter()
            .map(|rule| {
                let unit = match rule.frequency {
                    Frequency::Weekly => 7,
                    Frequency::Monthly => 31,
                    Frequency::Yearly => 366,
                };
                unit * i64::from(rule.interval)
            })
            .max()
            .unwrap_or(0)
            + SEARCH_PAD_DAYS
    }

    /// The expected day, when the schedule is the one shape the legacy shims handle: a single
    /// monthly day-of-month rule with no interval, adjustment, or end.
    fn legacy_day(&self) -> Option<i32> {
        let day = self.expected_day_of_month?;
        let [rule] = self.rules.as_slice() else {
            return None;
        };
        let legacy = rule.frequency == Frequency::Monthly
            && rule.day_of_month.is_some_and(|d| d != LAST)
            && rule.interval == 1
            && self.weekend_adjust == WeekendAdjust::None
            && self.end_mode == EndMode::Never;
        legacy.then_some(day)
    }
}

/// The shapes Sure's generator would crash on: a zero interval, a monthly or yearly rule with no
/// day, a nth-weekday rule without its ordinal, or a yearly rule without its month.
fn is_invalid_shape(rule: &RecurrenceRule) -> bool {
    if rule.interval < 1 {
        return true;
    }
    match rule.frequency {
        Frequency::Weekly => false,
        Frequency::Monthly => {
            rule.day_of_month.is_none()
                && (rule.weekday.is_none() || rule.weekday_ordinal.is_none())
        }
        Frequency::Yearly => {
            rule.month_of_year.is_none()
                || (rule.day_of_month.is_none()
                    && (rule.weekday.is_none() || rule.weekday_ordinal.is_none()))
        }
    }
}

/// Ruby's `wday`: Sunday is 0.
fn wday(date: NaiveDate) -> i32 {
    date.weekday().num_days_from_sunday() as i32
}

/// `Date.new(year, month, day)`, or `None` where Ruby raises `ArgumentError`.
fn ymd(year: i32, month: i32, day: i32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(year, u32::try_from(month).ok()?, u32::try_from(day).ok()?)
}

/// Ruby's `date.next_month`: the same day, clamped into the shorter month.
fn next_month(date: NaiveDate) -> NaiveDate {
    date.checked_add_months(Months::new(1)).unwrap_or(date)
}

fn end_of_month(date: NaiveDate) -> NaiveDate {
    let (year, month) = if date.month() == 12 {
        (date.year() + 1, 1)
    } else {
        (date.year(), date.month() + 1)
    };
    NaiveDate::from_ymd_opt(year, month, 1)
        .and_then(|first| first.pred_opt())
        .unwrap_or(date)
}

fn month_index(date: NaiveDate) -> i64 {
    i64::from(date.year()) * 12 + i64::from(date.month())
}

/// `(a / b).ceil()` for a positive divisor `b`.
fn ceil_div(a: i64, b: i64) -> i64 {
    let quotient = a.div_euclid(b);
    if a.rem_euclid(b) == 0 {
        quotient
    } else {
        quotient + 1
    }
}

fn nth_weekday_in_month(month_start: NaiveDate, weekday: i32, ordinal: i32) -> Option<NaiveDate> {
    if ordinal == LAST {
        let month_end = end_of_month(month_start);
        let back = (wday(month_end) - weekday).rem_euclid(7);
        return Some(month_end - Duration::days(i64::from(back)));
    }
    let first =
        month_start + Duration::days(i64::from((weekday - wday(month_start)).rem_euclid(7)));
    let candidate = first + Duration::days(7 * i64::from(ordinal - 1));
    (candidate.month() == month_start.month()).then_some(candidate)
}

/// The expected day within the month, clamped to the month's end. Serves the legacy shims only.
fn occurrence_in_month(date: NaiveDate, day: i32) -> NaiveDate {
    ymd(date.year(), date.month() as i32, day).unwrap_or_else(|| end_of_month(date))
}
